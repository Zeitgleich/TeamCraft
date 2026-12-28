//! When an app says that it isn't connected, one rule for every app (#2842). The core reconnects
//! by itself, so a connection that is back soon shows nothing; one that stays down longer than the
//! grace period does, and what only the user can sort out shows at once.
//!
//! The clock and the device's connectivity come from the app, and so do the texts. Web adds its own
//! cases on top (`offline_banner.rs`: a failed request, "no network" without a grace period), the
//! phones the bar along the top of the screen (`teamcraft-ffi`, `connection_notice.rs`).

use teamcraft_proto::SignInReason;

use crate::model::TimestampMs;
use crate::remote::{CoreConnection, NetworkInterception};

/// A connection that comes back within this long after it went down shows nothing.
pub const CONNECTION_GRACE_MS: i64 = 2_000;
/// After the app came back (from the background, the camera, a frozen tab) the reconnect it starts
/// gets this long before anything shows.
pub const RETURN_GRACE_MS: i64 = 10_000;

/// What the app says about its connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionNotice {
  /// The device itself has no network.
  DeviceOffline,
  Connecting,
  /// Connected, but the server answers late: messages still go out, only slower (issue #1064).
  Slow,
  /// Online, but the server isn't reachable; the next attempt is in this many seconds. Names what
  /// answered instead, if the core found out (a captive portal, a TLS-intercepting proxy).
  Unreachable {
    retry_in_secs: i64,
    maybe_interception: Option<NetworkInterception>,
  },
  /// The token was refused; says why when the server did (issue #667).
  SignInRequired(SignInReason),
}

/// Since when the connection is down, for the grace period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownSince {
  pub maybe_since_ms: Option<TimestampMs>,
  /// The app came back since: the longer [`RETURN_GRACE_MS`] applies.
  pub is_after_return: bool,
}

impl ConnectionNotice {
  /// What to say at `now_ms`, or nothing. The device's own connectivity wins over the server's:
  /// without a network the server can't be the problem. Without a core (`None`) there is nothing to
  /// say about the server.
  pub fn at(
    is_online: bool,
    maybe_connection: Option<CoreConnection>,
    down: DownSince,
    now_ms: TimestampMs,
    grace_ms: i64,
  ) -> Option<Self> {
    match maybe_connection {
      // Waiting doesn't fix it.
      Some(CoreConnection::SignInRequired { reason }) => return Some(Self::SignInRequired(reason)),
      // Connected, so no grace period: the core doesn't flip it back and forth.
      Some(CoreConnection::Slow) if is_online => return Some(Self::Slow),
      _ => {},
    }
    if !down.is_past_grace(now_ms, grace_ms) {
      return None;
    }
    if !is_online {
      return Some(Self::DeviceOffline);
    }
    match maybe_connection? {
      CoreConnection::Connecting => Some(Self::Connecting),
      // The attempt is due but hasn't started yet: "next attempt in 0 s" would read as stuck.
      CoreConnection::Offline {
        retry_at_ms,
        maybe_interception: None,
      } if retry_at_ms <= now_ms => Some(Self::Connecting),
      CoreConnection::Offline {
        retry_at_ms,
        maybe_interception,
      } => Some(Self::Unreachable {
        retry_in_secs: retry_at_ms.saturating_sub(now_ms).max(0).saturating_add(999) / 1000,
        maybe_interception,
      }),
      CoreConnection::Connected
      | CoreConnection::Slow
      | CoreConnection::SignInRequired { .. }
      // The app says that it needs an update (#2707); "unreachable" would send the user looking at
      // the network.
      | CoreConnection::UpdateRequired { .. } => None,
    }
  }

  /// Whether the user must do something: sign in again, sign in to the network, sort out a
  /// certificate. Everything else the app handles by itself.
  pub fn needs_user(&self) -> bool {
    matches!(
      self,
      Self::SignInRequired(_)
        | Self::Unreachable {
          maybe_interception: Some(_),
          ..
        }
    )
  }
}

impl DownSince {
  /// Follows the connection: the grace period starts when it goes down and ends when it is up.
  pub fn observe(self, is_down: bool, now_ms: TimestampMs) -> Self {
    match is_down {
      true => Self {
        maybe_since_ms: Some(self.maybe_since_ms.unwrap_or(now_ms)),
        ..self
      },
      false => Self::default(),
    }
  }

  /// The app is back: a connection that is down gets the longer grace period from now on, the time
  /// it was away doesn't count.
  pub fn app_returned(self, now_ms: TimestampMs) -> Self {
    match self.maybe_since_ms {
      Some(_) => Self {
        maybe_since_ms: Some(now_ms),
        is_after_return: true,
      },
      None => self,
    }
  }

  /// Down for at least the grace period. A clock that went back counts as just now.
  pub fn is_past_grace(self, now_ms: TimestampMs, grace_ms: i64) -> bool {
    let grace_ms = match self.is_after_return {
      true => grace_ms.max(RETURN_GRACE_MS),
      false => grace_ms,
    };
    self.is_longer_than(now_ms, grace_ms)
  }

  /// Down for at least `duration_ms`, counted like the grace period.
  pub fn is_longer_than(self, now_ms: TimestampMs, duration_ms: i64) -> bool {
    self
      .maybe_since_ms
      .is_some_and(|since| now_ms.saturating_sub(since) >= duration_ms)
  }
}

/// Whether the app counts as not connected: no network, or the core is (re)connecting. Only then can
/// the notice change with time alone, so only then does an app need a clock for it.
pub fn is_connection_down(is_online: bool, maybe_connection: Option<CoreConnection>) -> bool {
  !is_online
    || matches!(
      maybe_connection,
      Some(CoreConnection::Connecting | CoreConnection::Offline { .. })
    )
}

#[cfg(test)]
mod tests {
  use super::*;

  const CONNECTING: Option<CoreConnection> = Some(CoreConnection::Connecting);
  const CONNECTED: Option<CoreConnection> = Some(CoreConnection::Connected);
  const SLOW: Option<CoreConnection> = Some(CoreConnection::Slow);

  mod grace {
    use super::*;

    #[test]
    fn a_short_blip_stays_invisible() {
      let down = down_since(1_000);
      assert_eq!(notice(true, CONNECTING, down, 1_000), None);
      assert_eq!(
        notice(true, CONNECTING, down, 1_000 + CONNECTION_GRACE_MS - 1),
        None
      );
      let back = down.observe(false, 2_500);
      assert_eq!(notice(true, CONNECTED, back, 30_000), None);
    }

    #[test]
    fn a_connection_that_stays_down_shows_after_two_seconds() {
      assert_eq!(CONNECTION_GRACE_MS, 2_000);
      assert_eq!(
        notice(true, CONNECTING, down_since(1_000), 1_000 + CONNECTION_GRACE_MS),
        Some(ConnectionNotice::Connecting)
      );
    }

    /// Android drops a network's "validated" flag for a moment on every hand-over, iOS the path.
    #[test]
    fn a_short_network_gap_shows_nothing() {
      let down = down_since(0);
      assert_eq!(notice(false, CONNECTED, down, 1_000), None);
      assert_eq!(
        notice(false, CONNECTED, down, CONNECTION_GRACE_MS),
        Some(ConnectionNotice::DeviceOffline)
      );
    }

    #[test]
    fn it_runs_on_from_lost_to_connecting() {
      let down = down_since(1_000).observe(true, 5_000);
      assert_eq!(down, down_since(1_000));
    }

    #[test]
    fn being_connected_ends_it() {
      let down = down_since(1_000).observe(false, 2_000).observe(true, 20_000);
      assert_eq!(notice(true, CONNECTING, down, 21_000), None);
    }

    #[test]
    fn an_app_that_comes_back_gets_ten_seconds_from_then() {
      assert_eq!(RETURN_GRACE_MS, 10_000);
      let back = down_since(1_000).app_returned(600_000);
      assert_eq!(notice(true, CONNECTING, back, 605_000), None);
      assert_eq!(
        notice(true, CONNECTING, back, 600_000 + RETURN_GRACE_MS),
        Some(ConnectionNotice::Connecting)
      );
    }

    #[test]
    fn a_return_while_connected_starts_none() {
      assert_eq!(DownSince::default().app_returned(5_000), DownSince::default());
    }

    #[test]
    fn a_clock_that_went_back_shows_nothing_yet() {
      assert_eq!(notice(true, CONNECTING, down_since(10_000), 1_000), None);
    }
  }

  mod server {
    use super::*;

    #[test]
    fn a_connected_or_unknown_core_says_nothing() {
      assert_eq!(notice(true, CONNECTED, DownSince::default(), 0), None);
      assert_eq!(notice(true, None, down_since(0), 60_000), None);
    }

    #[test]
    fn unreachable_counts_down_to_the_next_attempt() {
      let unreachable = |retry_in_secs| {
        Some(ConnectionNotice::Unreachable {
          retry_in_secs,
          maybe_interception: None,
        })
      };
      let connection = offline(17_500, None);
      assert_eq!(notice(true, connection, down_since(0), 9_500), unreachable(8));
      assert_eq!(notice(true, connection, down_since(0), 17_499), unreachable(1));
    }

    #[test]
    fn a_due_attempt_reads_as_connecting() {
      assert_eq!(
        notice(true, offline(17_500, None), down_since(0), 17_500),
        Some(ConnectionNotice::Connecting)
      );
    }

    #[test]
    fn what_answered_instead_is_named_also_when_the_attempt_is_due() {
      let portal = Some(NetworkInterception::CaptivePortal);
      for (now_ms, retry_in_secs) in [(10_000, 2), (13_000, 0)] {
        assert_eq!(
          notice(true, offline(12_000, portal), down_since(0), now_ms),
          Some(ConnectionNotice::Unreachable {
            retry_in_secs,
            maybe_interception: portal
          })
        );
      }
    }

    #[test]
    fn a_missing_network_wins_over_the_server() {
      for connection in [offline(30_000, None), CONNECTING, SLOW, None] {
        assert_eq!(
          notice(false, connection, down_since(0), 20_000),
          Some(ConnectionNotice::DeviceOffline)
        );
      }
    }

    #[test]
    fn a_slow_link_says_so_at_once_and_is_not_down() {
      assert_eq!(
        notice(true, SLOW, DownSince::default(), 0),
        Some(ConnectionNotice::Slow)
      );
      assert!(!is_connection_down(true, SLOW));
    }

    #[test]
    fn a_refused_sign_in_shows_at_once_with_its_reason() {
      for reason in [SignInReason::SessionEnded, SignInReason::NoTeamcraftRole] {
        let refused = Some(CoreConnection::SignInRequired { reason });
        for is_online in [true, false] {
          assert_eq!(
            notice(is_online, refused, DownSince::default(), 0),
            Some(ConnectionNotice::SignInRequired(reason))
          );
        }
      }
    }

    #[test]
    fn a_needed_update_is_not_the_networks_fault() {
      let update = Some(CoreConnection::UpdateRequired { retry_at_ms: 0 });
      assert_eq!(notice(true, update, down_since(0), 60_000), None);
    }
  }

  #[test]
  fn what_counts_as_down() {
    assert!(is_connection_down(false, CONNECTED));
    assert!(is_connection_down(true, CONNECTING));
    assert!(is_connection_down(true, offline(0, None)));
    assert!(!is_connection_down(true, CONNECTED));
    assert!(!is_connection_down(true, None));
    let refused = CoreConnection::SignInRequired {
      reason: SignInReason::Unknown,
    };
    assert!(!is_connection_down(true, Some(refused)));
  }

  #[test]
  fn only_what_the_user_must_act_on_needs_them() {
    let unreachable = |maybe_interception| ConnectionNotice::Unreachable {
      retry_in_secs: 3,
      maybe_interception,
    };
    assert!(ConnectionNotice::SignInRequired(SignInReason::Unknown).needs_user());
    assert!(unreachable(Some(NetworkInterception::UntrustedCertificate)).needs_user());
    assert!(!unreachable(None).needs_user());
    assert!(!ConnectionNotice::DeviceOffline.needs_user());
    assert!(!ConnectionNotice::Connecting.needs_user());
    assert!(!ConnectionNotice::Slow.needs_user());
  }

  fn notice(
    is_online: bool,
    maybe_connection: Option<CoreConnection>,
    down: DownSince,
    now_ms: TimestampMs,
  ) -> Option<ConnectionNotice> {
    ConnectionNotice::at(is_online, maybe_connection, down, now_ms, CONNECTION_GRACE_MS)
  }

  fn down_since(since_ms: TimestampMs) -> DownSince {
    DownSince::default().observe(true, since_ms)
  }

  fn offline(
    retry_at_ms: TimestampMs,
    maybe_interception: Option<NetworkInterception>,
  ) -> Option<CoreConnection> {
    Some(CoreConnection::Offline {
      retry_at_ms,
      maybe_interception,
    })
  }
}
