//! What the phones say about the connection (#2842): the rule is
//! `teamcraft_client_api::connection_notice`, shared with desktop and web. The apps keep the
//! [`ConnectionDownSince`] of this process, tell it what changed, and pick the texts.

use teamcraft_client_api::connection_notice::{
  self, CONNECTION_GRACE_MS, ConnectionNotice as SharedNotice, DownSince,
};
use teamcraft_client_api::remote::{CoreConnection, NetworkInterception as CoreInterception};
use teamcraft_proto::SignInReason;

use crate::types::{ConnectionState, NetworkInterception};

/// What the app says about its connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionNotice {
  /// The device has no network.
  DeviceOffline,
  Connecting,
  /// The sync loop should run but couldn't be started; the app keeps trying (issue #1142).
  SyncNotStarted,
  /// Connected, but the server answers late (a saturated link): messages still go out (#1064).
  Slow,
  /// Online, but the server isn't reachable; the next attempt is in `retry_in_seconds`. Names what
  /// answered instead, if the core found out (a captive portal, a TLS-intercepting proxy).
  Unreachable {
    retry_in_seconds: i64,
    maybe_interception: Option<NetworkInterception>,
  },
  /// The server refused the token; shown at once, waiting doesn't fix it.
  SignInRequired,
  /// The identity provider lists no role for the account any more; an admin has to give one back.
  NoRoleLeft,
}

/// The thin bar along the top of the screen: red while the app can't reach the server, yellow while
/// it connects, gone once connected. Reconnecting is the app's job, so this is all it says; only
/// what the user must act on is a banner with text ([`connection_needs_banner`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionStrip {
  Down,
  Connecting,
}

/// Since when the connection is down, for the grace period. The device being offline gets the grace
/// period too, unlike on the web: Android drops a network's "validated" flag for a moment on every
/// hand-over (Wi-Fi to mobile, leaving Doze) and iOS the path, which must not flash the strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct ConnectionDownSince {
  #[uniffi(default = None)]
  pub maybe_since_ms: Option<i64>,
  #[uniffi(default = false)]
  pub is_after_return: bool,
}

/// Follows the connection. Call it on every change of its inputs; `is_sync_start_failing` is the
/// sync loop that couldn't start, which leaves the last state standing (it may read as connected).
#[uniffi::export]
pub fn connection_observed(
  down: ConnectionDownSince,
  is_online: bool,
  maybe_connection: Option<ConnectionState>,
  is_sync_start_failing: bool,
  now_ms: i64,
) -> ConnectionDownSince {
  let is_down = is_sync_start_failing || is_connection_down(is_online, maybe_connection);
  DownSince::from(down).observe(is_down, now_ms).into()
}

/// The app is back in the foreground: a connection that is down gets the longer grace period from
/// now on (issues #700, #713).
#[uniffi::export]
pub fn connection_app_returned(down: ConnectionDownSince, now_ms: i64) -> ConnectionDownSince {
  DownSince::from(down).app_returned(now_ms).into()
}

/// Whether the app counts as not connected: no network, or the core is (re)connecting.
#[uniffi::export]
pub fn is_connection_down(is_online: bool, maybe_connection: Option<ConnectionState>) -> bool {
  connection_notice::is_connection_down(is_online, maybe_connection.map(Into::into))
}

/// What to say at `now_ms`, or nothing. No core open (`None`): nothing to say about the server.
#[uniffi::export]
pub fn connection_notice(
  is_online: bool,
  maybe_connection: Option<ConnectionState>,
  down: ConnectionDownSince,
  is_sync_start_failing: bool,
  now_ms: i64,
) -> Option<ConnectionNotice> {
  let down = DownSince::from(down);
  let maybe_notice = SharedNotice::at(
    is_online,
    maybe_connection.map(Into::into),
    down,
    now_ms,
    CONNECTION_GRACE_MS,
  );
  match maybe_notice {
    // These don't depend on the sync loop.
    Some(SharedNotice::SignInRequired(_) | SharedNotice::Slow | SharedNotice::DeviceOffline) => {},
    _ if is_sync_start_failing && down.is_past_grace(now_ms, CONNECTION_GRACE_MS) => {
      return Some(ConnectionNotice::SyncNotStarted);
    },
    _ => {},
  }
  maybe_notice.map(Into::into)
}

/// The bar for a notice, if it shows one.
#[uniffi::export]
pub fn connection_strip(notice: ConnectionNotice) -> Option<ConnectionStrip> {
  match notice {
    ConnectionNotice::DeviceOffline
    | ConnectionNotice::SyncNotStarted
    | ConnectionNotice::Unreachable {
      maybe_interception: None,
      ..
    } => Some(ConnectionStrip::Down),
    ConnectionNotice::Connecting => Some(ConnectionStrip::Connecting),
    // Connected, only slow: nothing is wrong. What the user must act on is the banner.
    ConnectionNotice::Slow
    | ConnectionNotice::Unreachable { .. }
    | ConnectionNotice::SignInRequired
    | ConnectionNotice::NoRoleLeft => None,
  }
}

/// Whether the user must do something: sign in again, sign in to the network, a certificate.
#[uniffi::export]
pub fn connection_needs_banner(notice: ConnectionNotice) -> bool {
  match notice {
    ConnectionNotice::SignInRequired | ConnectionNotice::NoRoleLeft => true,
    ConnectionNotice::Unreachable {
      maybe_interception, ..
    } => maybe_interception.is_some(),
    ConnectionNotice::DeviceOffline
    | ConnectionNotice::Connecting
    | ConnectionNotice::SyncNotStarted
    | ConnectionNotice::Slow => false,
  }
}

impl From<ConnectionDownSince> for DownSince {
  fn from(down: ConnectionDownSince) -> Self {
    Self {
      maybe_since_ms: down.maybe_since_ms,
      is_after_return: down.is_after_return,
    }
  }
}

impl From<DownSince> for ConnectionDownSince {
  fn from(down: DownSince) -> Self {
    Self {
      maybe_since_ms: down.maybe_since_ms,
      is_after_return: down.is_after_return,
    }
  }
}

impl From<ConnectionState> for CoreConnection {
  fn from(state: ConnectionState) -> Self {
    match state {
      ConnectionState::Connecting => Self::Connecting,
      ConnectionState::Connected => Self::Connected,
      ConnectionState::Slow => Self::Slow,
      ConnectionState::Offline {
        retry_at_ms,
        maybe_interception,
      } => Self::Offline {
        retry_at_ms,
        maybe_interception: maybe_interception.map(|kind| match kind {
          NetworkInterception::CaptivePortal => CoreInterception::CaptivePortal,
          NetworkInterception::UntrustedCertificate => CoreInterception::UntrustedCertificate,
        }),
      },
      ConnectionState::SignInRequired => Self::SignInRequired {
        reason: SignInReason::Unknown,
      },
      ConnectionState::NoRoleLeft => Self::SignInRequired {
        reason: SignInReason::NoTeamcraftRole,
      },
    }
  }
}

impl From<SharedNotice> for ConnectionNotice {
  fn from(notice: SharedNotice) -> Self {
    match notice {
      SharedNotice::DeviceOffline => Self::DeviceOffline,
      SharedNotice::Connecting => Self::Connecting,
      SharedNotice::Slow => Self::Slow,
      SharedNotice::Unreachable {
        retry_in_secs,
        maybe_interception,
      } => Self::Unreachable {
        retry_in_seconds: retry_in_secs,
        maybe_interception: maybe_interception.and_then(|kind| match kind {
          CoreInterception::CaptivePortal => Some(NetworkInterception::CaptivePortal),
          CoreInterception::UntrustedCertificate => Some(NetworkInterception::UntrustedCertificate),
          // `ConnectionState` never carries it to the phones.
          CoreInterception::ProofRefused => None,
        }),
      },
      SharedNotice::SignInRequired(SignInReason::NoTeamcraftRole) => Self::NoRoleLeft,
      SharedNotice::SignInRequired(_) => Self::SignInRequired,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const CONNECTED: Option<ConnectionState> = Some(ConnectionState::Connected);
  const PORTAL: ConnectionNotice = ConnectionNotice::Unreachable {
    retry_in_seconds: 3,
    maybe_interception: Some(NetworkInterception::CaptivePortal),
  };
  const UNREACHABLE: ConnectionNotice = ConnectionNotice::Unreachable {
    retry_in_seconds: 3,
    maybe_interception: None,
  };

  #[test]
  fn a_sync_that_could_not_start_is_named_after_the_grace_period() {
    let down = connection_observed(ConnectionDownSince::default(), true, CONNECTED, true, 0);
    assert_eq!(down.maybe_since_ms, Some(0));
    let at = |is_online, connection, now_ms| connection_notice(is_online, connection, down, true, now_ms);
    assert_eq!(at(true, CONNECTED, CONNECTION_GRACE_MS - 1), None);
    for connection in [CONNECTED, Some(ConnectionState::Connecting), None] {
      assert_eq!(
        at(true, connection, CONNECTION_GRACE_MS),
        Some(ConnectionNotice::SyncNotStarted)
      );
    }
    assert_eq!(
      at(false, CONNECTED, CONNECTION_GRACE_MS),
      Some(ConnectionNotice::DeviceOffline)
    );
    assert_eq!(
      at(true, Some(ConnectionState::SignInRequired), CONNECTION_GRACE_MS),
      Some(ConnectionNotice::SignInRequired)
    );
    // The loop runs again.
    let up = connection_observed(down, true, CONNECTED, false, 5_000);
    assert_eq!(up, ConnectionDownSince::default());
  }

  #[test]
  fn a_return_restarts_the_grace_period() {
    let connecting = Some(ConnectionState::Connecting);
    let down = connection_observed(ConnectionDownSince::default(), true, connecting, false, 1_000);
    let back = connection_app_returned(down, 50_000);
    assert_eq!(
      back,
      ConnectionDownSince {
        maybe_since_ms: Some(50_000),
        is_after_return: true
      }
    );
    assert_eq!(connection_notice(true, connecting, back, false, 59_999), None);
    assert_eq!(
      connection_notice(true, connecting, back, false, 60_000),
      Some(ConnectionNotice::Connecting)
    );
  }

  #[test]
  fn a_refused_sign_in_and_a_lost_role_are_told_apart() {
    let at = |state| connection_notice(true, Some(state), ConnectionDownSince::default(), false, 0);
    assert_eq!(
      at(ConnectionState::SignInRequired),
      Some(ConnectionNotice::SignInRequired)
    );
    assert_eq!(
      at(ConnectionState::NoRoleLeft),
      Some(ConnectionNotice::NoRoleLeft)
    );
  }

  #[test]
  fn the_strip_is_red_while_down_and_yellow_while_connecting() {
    for down in [
      ConnectionNotice::DeviceOffline,
      ConnectionNotice::SyncNotStarted,
      UNREACHABLE,
    ] {
      assert_eq!(connection_strip(down), Some(ConnectionStrip::Down));
    }
    assert_eq!(
      connection_strip(ConnectionNotice::Connecting),
      Some(ConnectionStrip::Connecting)
    );
  }

  #[test]
  fn what_the_user_must_act_on_is_a_banner_and_no_strip() {
    for notice in [
      ConnectionNotice::SignInRequired,
      ConnectionNotice::NoRoleLeft,
      PORTAL,
    ] {
      assert!(connection_needs_banner(notice));
      assert_eq!(connection_strip(notice), None);
    }
    for notice in [
      ConnectionNotice::DeviceOffline,
      ConnectionNotice::SyncNotStarted,
      ConnectionNotice::Connecting,
      ConnectionNotice::Slow,
      UNREACHABLE,
    ] {
      assert!(!connection_needs_banner(notice));
    }
    assert_eq!(connection_strip(ConnectionNotice::Slow), None, "connected");
  }
}
