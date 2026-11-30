use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{CallId, ConversationId, DeviceId, MeetingId, UnixMillis, UserId};

/// Body of `POST /api/v1/conversations/{conversation_id}/call/join-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCallJoinTokenRequest {
  /// The caller's device that will join; it becomes the DAVE member identity.
  pub device_id: DeviceId,
}

/// A short-lived token for joining the conversation's call on the SFU.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CallJoinTokenResponse {
  pub call_id: CallId,
  /// Signed join token for `CallClientMessage::Join`.
  pub token: String,
  /// WebTransport URL of the SFU, e.g. `https://sfu.example.com:4433/call`.
  pub sfu_url: String,
  /// WebSocket URL of the SFU's fallback for networks that block UDP (ARCHITECTURE.md §6.6), e.g.
  /// `wss://sfu.example.com/call/ws`. Clients use it only when QUIC doesn't connect. Absent
  /// from older servers, and when the instance turned the fallback off.
  #[serde(rename = "sfu_fallback_url", default, skip_serializing_if = "Option::is_none")]
  pub maybe_sfu_fallback_url: Option<String>,
  pub expires_at: UnixMillis,
  /// SHA-256s of the SFU's certificates (64 hex digits each) when they are short-lived self-signed
  /// ones (test and development setups): browsers accept them through `serverCertificateHashes`.
  /// Several while one certificate replaces another. Empty when the certificate chains to a trusted
  /// root. The SFU only forwards end-to-end encrypted media, so this decides reachability, not
  /// confidentiality.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub sfu_certificate_sha256: Vec<String>,
  /// The call is a 1:1 direct message call that ends for both as soon as one side leaves (issue
  /// #997, the instance setting `one_to_one_call_ends_for_both`): a device hanging up plays the
  /// hang-up tone. Absent from older servers: such a call keeps running for the other side.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub ends_when_one_side_leaves: bool,
}

// Join tokens don't belong in logs.
/// Body of `POST /api/v1/calls/probe-ticket` (#1959).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateCallProbeTicketRequest {
  /// The caller's device that measures its link.
  pub device_id: DeviceId,
  /// The meeting whose lobby the caller waits in. Guests must name it: they get a ticket only
  /// while they wait in, or were let into, a meeting that isn't over.
  #[serde(rename = "meeting_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_meeting_id: Option<MeetingId>,
}

/// A short-lived ticket for measuring the link to the SFU before joining (#1959).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CallProbeTicketResponse {
  /// Signed ticket for `CallClientMessage::Probe`.
  pub ticket: String,
  /// WebTransport URL of the SFU, as in [`CallJoinTokenResponse::sfu_url`].
  pub sfu_url: String,
  pub expires_at: UnixMillis,
  /// As in [`CallJoinTokenResponse::sfu_certificate_sha256`].
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub sfu_certificate_sha256: Vec<String>,
}

impl std::fmt::Debug for CallProbeTicketResponse {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("CallProbeTicketResponse")
      .field("ticket", &"[redacted]")
      .field("sfu_url", &self.sfu_url)
      .field("expires_at", &self.expires_at)
      .finish()
  }
}

impl std::fmt::Debug for CallJoinTokenResponse {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("CallJoinTokenResponse")
      .field("call_id", &self.call_id)
      .field("token", &"[redacted]")
      .field("maybe_sfu_fallback_url", &self.maybe_sfu_fallback_url)
      .field("sfu_url", &self.sfu_url)
      .field("expires_at", &self.expires_at)
      .field("ends_when_one_side_leaves", &self.ends_when_one_side_leaves)
      .finish()
  }
}

/// Why a call ended (`call_end`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CallEndCause {
  /// The last participant left, or the server lost the call (its SFU fell silent).
  #[default]
  LastLeft,
  /// A 1:1 direct message call: one side left (hung up, closed the app, or was dropped after the
  /// reconnect grace period), so the call ended for both (issue #997). Devices still in it leave by
  /// themselves, with the hang-up tone and a short "Call ended".
  OneSideLeft,
  /// A cause of a newer server: taken as [`Self::LastLeft`].
  #[serde(other)]
  Unknown,
}

impl CallEndCause {
  pub fn is_last_left(&self) -> bool {
    *self == Self::LastLeft
  }
}

/// Why a ringing call stopped ringing (`call_update`, `call_end`; notifications.md, "Calls",
/// #2500). The caller hears and reads it: a distinct tone and "Declined" or "Busy" instead of "No
/// answer".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RingEndCause {
  /// Somebody who was rung joined the call.
  Answered,
  /// Everybody who was rung declined (in a 1:1 call: the other person).
  Declined,
  /// Everybody who was rung declined, each of them while in another call.
  Busy,
  /// Nobody answered within the ring timeout.
  TimedOut,
  /// The call ended while it rang: the caller hung up.
  Cancelled,
  /// A cause of a newer server: read like [`Self::TimedOut`] ("No answer").
  #[serde(other)]
  Unknown,
}

/// Body of `POST /api/v1/conversations/{conversation_id}/call/decline`: the caller declines the
/// ringing call `call_id` (#2500). In a DM the ring ends for everybody; in a group DM only for the
/// caller, until everybody who was rung declined. The call ID makes a retry idempotent: declining
/// the same call again changes nothing, and a decline of a call that is over (answered on another
/// device, timed out, replaced by a newer call) is refused as `call_not_found` or ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeclineCallRequest {
  pub call_id: CallId,
}

/// One device in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub struct CallRosterEntry {
  pub user_id: UserId,
  pub device_id: DeviceId,
}

/// Body of `POST /api/v1/conversations/{conversation_id}/call/move`: a call moves into a meeting
/// room because somebody added people to it (docs/meetings.md, "A call becomes a meeting"): a DM or
/// group DM call for "Add people", any call for "Add notetaker" where the user can't add the
/// notetaker to the conversation (e2ee.md §8.2, "In every call"). The caller is in the call and
/// organizes the meeting; everybody in the call is told to switch over (`call_move`), and the
/// added people are rung in the meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MoveCallRequest {
  /// The meeting chat the call moves into.
  pub to_conversation_id: ConversationId,
  /// The added people: they ring in the meeting chat (members of it only).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub ring_user_ids: Vec<UserId>,
}

/// `GET /api/v1/conversations/{id}/call`: the call that is running in the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CallStateResponse {
  pub call_id: CallId,
  pub conversation_id: ConversationId,
  pub started_by: UserId,
  pub started_at: UnixMillis,
  /// DMs and group DMs ring until someone else joins or the ring timeout passes.
  pub is_ringing: bool,
  pub participants: Vec<CallRosterEntry>,
}

/// `GET /api/v1/calls`: the calls running in the caller's conversations, so a client can check the
/// roster its call events built (issue #976): one it missed the end of is gone from this list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
pub struct ListRunningCallsResponse {
  pub calls: Vec<CallStateResponse>,
}

/// `POST {sfu}/internal/v1/calls/control`: a meeting host's action, which the server has authorized,
/// forwarded to the SFU running the call. Internal: authenticated with the SFU registration token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuControlRequest {
  pub call_id: CallId,
  /// The host who acted (shown to participants).
  pub by_user_id: UserId,
  /// Flattened: `"action": "remove_participant", "user_id": "2"` sit next to `call_id`.
  #[serde(flatten)]
  pub action: SfuControlAction,
}

/// What a meeting host can do to a running call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SfuControlAction {
  /// Ask every participant to mute (they may unmute).
  MuteAll,
  /// Disconnect all of the user's devices; the SFU refuses them for the rest of the call.
  RemoveParticipant {
    user_id: UserId,
  },
  /// No new participants until unlocked.
  Lock,
  Unlock,
  /// Disconnect everyone.
  End,
  /// Disconnect all of the user's devices because the user left the call on all of them ("Leave on
  /// all devices"); unlike [`Self::RemoveParticipant`] they may join again. Not a host control: the
  /// server sends it for the user themselves.
  DisconnectUser {
    user_id: UserId,
  },
  #[serde(other)]
  Unknown,
}

/// Body of the SFU's reports `POST /api/internal/v1/calls/participants/{joined,left}`. Internal:
/// authenticated with the SFU's registration token, not with a user token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuParticipantReport {
  pub call_id: CallId,
  pub user_id: UserId,
  pub device_id: DeviceId,
}

/// Body of the SFU's report `POST /api/internal/v1/calls/recording` (issue #2117): a device's
/// signed recording notice (e2ee.md §8.3) turned from stopped to recording or back. The SFU reads
/// the notice's claimed state, call and device (it is signed, not encrypted) but can't check the
/// signature; it reports only notices that name the call and the device that sent them, so a
/// device can only ever speak for itself, as in the notice everybody else is shown. The server
/// writes the audit entries from these. Internal: authenticated with the SFU's registration token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuRecordingReport {
  pub call_id: CallId,
  pub user_id: UserId,
  pub device_id: DeviceId,
  pub state: SfuRecordingState,
  /// Devices in the call: at a start, those there then; at a stop, the most at once while the
  /// recording ran, as far as this SFU saw it.
  pub participants: u32,
}

wire_enum! {
  /// What a device's latest recording notice says.
  pub enum SfuRecordingState {
    Recording => "recording",
    Stopped => "stopped",
  }
}

/// Body of `POST /api/internal/v1/calls/roster`: every call the SFU runs and who is in it, sent when
/// the SFU starts, periodically and after a call moved between a user's devices. The server
/// reconciles its roster with it, so a lost or never sent leave can't keep a device in a call for
/// good (#684). Internal: authenticated with the SFU's registration token. It travels in the same
/// ordered queue as the join and leave reports, so it never overtakes one of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuRosterReport {
  /// How long the SFU has been running, in seconds. A freshly (re)started SFU has lost its rooms;
  /// the server gives the devices that were in them time to rejoin before it drops them.
  pub uptime_secs: u64,
  pub calls: Vec<SfuCallRoster>,
  /// How calls went since the SFU's last roster report, for the server's health check
  /// `call_quality` (#1666). Absent from older SFUs.
  #[serde(rename = "quality", default, skip_serializing_if = "Option::is_none")]
  pub maybe_quality: Option<SfuCallQuality>,
}

/// The upper bounds, in tenths of a percent, of the buckets [`SfuCallQuality::loss_buckets`] counts
/// in; one more bucket counts what is above the last. The same as the SFU's
/// `teamcraft_sfu_downlink_loss_ratio` histogram.
pub const CALL_LOSS_BUCKETS_PERMILLE: [u32; 8] = [1, 5, 10, 20, 50, 100, 200, 500];

/// Aggregates over every call on the SFU since its last report: no call, user, device or address.
/// Counts that add up, so the server can sum reports over its own window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuCallQuality {
  /// Samples of the downlink loss of busy QUIC sessions (one per session every 10 s), counted per
  /// bucket of [`CALL_LOSS_BUCKETS_PERMILLE`], plus one for above the last bound. Not cumulative.
  pub loss_buckets: Vec<u32>,
  /// Sessions that joined a call over QUIC (UDP).
  pub quic_sessions: u32,
  /// Sessions that joined over the WebSocket fallback (UDP blocked on the way).
  pub fallback_sessions: u32,
  /// What went wrong in the window (docs/crash-reports.md, "The SFU's incidents"). Absent from an
  /// older SFU: none.
  #[serde(default)]
  pub incidents: SfuCallIncidents,
}

/// Incidents of the SFU's calls since its last report, counted, no call or device named; the server
/// reports them to the crash reports' backend, rate limited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuCallIncidents {
  /// DAVE groups started over because no member committed the proposals in time (#1555).
  #[serde(default)]
  pub dave_restarts: u32,
  /// Strikes given to joiners of those stalled proposals.
  #[serde(default)]
  pub dave_strikes: u32,
  /// Joiners refused after stalling the group too often.
  #[serde(default)]
  pub dave_refusals: u32,
  /// DAVE transitions executed at their deadline before every member was ready.
  #[serde(default)]
  pub dave_late_transitions: u32,
  /// Participants disconnected because their signaling queue overflowed.
  #[serde(default)]
  pub signaling_overflows: u32,
}

impl SfuCallIncidents {
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }

  /// Adds `other`'s counts, saturating.
  pub fn add(&mut self, other: Self) {
    self.dave_restarts = self.dave_restarts.saturating_add(other.dave_restarts);
    self.dave_strikes = self.dave_strikes.saturating_add(other.dave_strikes);
    self.dave_refusals = self.dave_refusals.saturating_add(other.dave_refusals);
    self.dave_late_transitions = self
      .dave_late_transitions
      .saturating_add(other.dave_late_transitions);
    self.signaling_overflows = self.signaling_overflows.saturating_add(other.signaling_overflows);
  }
}

/// One call on the SFU, with every device in it (also those reconnecting). Also the answer of the
/// SFU's `GET {sfu}/internal/v1/calls/roster`, which a starting server reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SfuCallRoster {
  pub call_id: CallId,
  pub participants: Vec<CallRosterEntry>,
  /// The call's conversation, from the server-signed join tokens: a server that restarted and lost
  /// its calls takes this one over. Missing when the tokens came from an older server.
  #[serde(rename = "conversation_id", default, skip_serializing_if = "Option::is_none")]
  pub maybe_conversation_id: Option<ConversationId>,
  /// Who joined the room first, and when (the SFU's clock): the start a restarted server shows.
  #[serde(rename = "started_by", default, skip_serializing_if = "Option::is_none")]
  pub maybe_started_by: Option<UserId>,
  #[serde(rename = "started_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_started_at: Option<UnixMillis>,
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{Id, Snowflake};

  #[test]
  fn ring_end_causes_have_a_stable_wire_format() {
    for (cause, wire) in [
      (RingEndCause::Answered, r#""answered""#),
      (RingEndCause::Declined, r#""declined""#),
      (RingEndCause::Busy, r#""busy""#),
      (RingEndCause::TimedOut, r#""timed_out""#),
      (RingEndCause::Cancelled, r#""cancelled""#),
    ] {
      assert_eq!(serde_json::to_string(&cause).unwrap(), wire);
      assert_eq!(serde_json::from_str::<RingEndCause>(wire).unwrap(), cause);
    }
    let newer: RingEndCause = serde_json::from_str(r#""forwarded""#).unwrap();
    assert_eq!(newer, RingEndCause::Unknown);
  }

  #[test]
  fn decline_requests_have_a_stable_wire_format() {
    let request = DeclineCallRequest {
      call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
    };
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(json, r#"{"call_id":"7"}"#);
    assert_eq!(
      serde_json::from_str::<DeclineCallRequest>(&json).unwrap(),
      request
    );
  }

  #[test]
  fn recording_reports_have_a_stable_wire_format() {
    let report = SfuRecordingReport {
      call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
      user_id: UserId::from_snowflake(Snowflake::new(8).unwrap()),
      device_id: DeviceId::from_snowflake(Snowflake::new(9).unwrap()),
      state: SfuRecordingState::Recording,
      participants: 3,
    };
    let json = serde_json::to_string(&report).unwrap();
    assert_eq!(
      json,
      r#"{"call_id":"7","user_id":"8","device_id":"9","state":"recording","participants":3}"#
    );
    assert_eq!(serde_json::from_str::<SfuRecordingReport>(&json).unwrap(), report);
    let newer: SfuRecordingReport =
      serde_json::from_str(&json.replace(r#""recording""#, r#""paused""#)).unwrap();
    assert_eq!(newer.state, SfuRecordingState::Unknown("paused".into()));
  }

  #[test]
  fn control_requests_have_a_stable_wire_format() {
    let request = SfuControlRequest {
      call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
      by_user_id: UserId::from_snowflake(Snowflake::new(1).unwrap()),
      action: SfuControlAction::RemoveParticipant {
        user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      },
    };
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(
      json,
      r#"{"call_id":"7","by_user_id":"1","action":"remove_participant","user_id":"2"}"#
    );
    assert_eq!(serde_json::from_str::<SfuControlRequest>(&json).unwrap(), request);
    let unknown: SfuControlAction = serde_json::from_str(r#"{"action":"spotlight"}"#).unwrap();
    assert_eq!(unknown, SfuControlAction::Unknown);
  }

  #[test]
  fn leaving_on_all_devices_has_a_stable_wire_format() {
    let request = SfuControlRequest {
      call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
      by_user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      action: SfuControlAction::DisconnectUser {
        user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
      },
    };
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(
      json,
      r#"{"call_id":"7","by_user_id":"2","action":"disconnect_user","user_id":"2"}"#
    );
    assert_eq!(serde_json::from_str::<SfuControlRequest>(&json).unwrap(), request);
  }

  #[test]
  fn roster_reports_have_a_stable_wire_format() {
    let report = SfuRosterReport {
      uptime_secs: 90,
      calls: vec![SfuCallRoster {
        call_id: CallId::from_snowflake(Snowflake::new(7).unwrap()),
        participants: vec![CallRosterEntry {
          user_id: UserId::from_snowflake(Snowflake::new(2).unwrap()),
          device_id: DeviceId::from_snowflake(Snowflake::new(3).unwrap()),
        }],
        maybe_conversation_id: Some(ConversationId::from_snowflake(Snowflake::new(9).unwrap())),
        maybe_started_by: Some(UserId::from_snowflake(Snowflake::new(2).unwrap())),
        maybe_started_at: Some(UnixMillis(1000)),
      }],
      maybe_quality: None,
    };
    let json = serde_json::to_string(&report).unwrap();
    assert_eq!(
      json,
      r#"{"uptime_secs":90,"calls":[{"call_id":"7","participants":[{"user_id":"2","device_id":"3"}],"conversation_id":"9","started_by":"2","started_at":1000}]}"#
    );
    assert_eq!(serde_json::from_str::<SfuRosterReport>(&json).unwrap(), report);
    let older: SfuRosterReport =
      serde_json::from_str(r#"{"uptime_secs":1,"calls":[{"call_id":"7","participants":[]}]}"#).unwrap();
    assert_eq!(older.calls[0].maybe_conversation_id, None);
    assert_eq!(older.maybe_quality, None);
  }

  #[test]
  fn call_quality_rides_along_with_the_roster() {
    let report = SfuRosterReport {
      uptime_secs: 5,
      calls: Vec::new(),
      maybe_quality: Some(SfuCallQuality {
        loss_buckets: vec![3, 0, 0, 0, 1, 0, 0, 0, 0],
        quic_sessions: 4,
        fallback_sessions: 1,
        incidents: SfuCallIncidents {
          dave_restarts: 1,
          dave_strikes: 2,
          ..SfuCallIncidents::default()
        },
      }),
    };
    let json = serde_json::to_string(&report).unwrap();
    assert_eq!(
      json,
      concat!(
        r#"{"uptime_secs":5,"calls":[],"quality":{"loss_buckets":[3,0,0,0,1,0,0,0,0],"quic_sessions":4,"#,
        r#""fallback_sessions":1,"incidents":{"dave_restarts":1,"dave_strikes":2,"dave_refusals":0,"#,
        r#""dave_late_transitions":0,"signaling_overflows":0}}}"#
      )
    );
    assert_eq!(serde_json::from_str::<SfuRosterReport>(&json).unwrap(), report);
    let older: SfuCallQuality =
      serde_json::from_str(r#"{"loss_buckets":[],"quic_sessions":1,"fallback_sessions":0}"#).unwrap();
    assert!(older.incidents.is_empty());
  }

  #[test]
  fn move_requests_have_a_stable_wire_format() {
    let request = MoveCallRequest {
      to_conversation_id: ConversationId::from_snowflake(Snowflake::new(3).unwrap()),
      ring_user_ids: vec![UserId::from_snowflake(Snowflake::new(4).unwrap())],
    };
    let json = serde_json::to_string(&request).unwrap();
    assert_eq!(json, r#"{"to_conversation_id":"3","ring_user_ids":["4"]}"#);
    assert_eq!(serde_json::from_str::<MoveCallRequest>(&json).unwrap(), request);
    let nobody_rung: MoveCallRequest = serde_json::from_str(r#"{"to_conversation_id":"3"}"#).unwrap();
    assert!(nobody_rung.ring_user_ids.is_empty());
  }
}
