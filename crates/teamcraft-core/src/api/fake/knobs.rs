//! Test knobs of the fake server that belong to no area: the network, sessions and the clock.

use teamcraft_proto::{ClientCompatibilityResponse, UserId};

use super::{FakeServer, FakeServerApi, NetworkCut};
use crate::api::ApiError;

impl FakeServer {
  /// How many device link requests the server holds.
  pub fn link_requests_held(&self) -> usize {
    self.lock().link_requests.len()
  }

  /// While offline, every REST call of this user fails with a network error. Coming back online
  /// also disarms a network cut that hasn't hit yet.
  pub fn set_offline(&self, user: UserId, is_offline: bool) {
    let mut state = self.lock();
    if is_offline {
      state.offline_users.insert(user);
    } else {
      state.offline_users.remove(&user);
      state.network_cuts.remove(&user);
    }
  }

  /// While set, this user's REST calls are answered with 401 (an expired access token).
  pub fn set_signed_out(&self, user: UserId, is_signed_out: bool) {
    let mut state = self.lock();
    if is_signed_out {
      state.signed_out_users.insert(user);
    } else {
      state.signed_out_users.remove(&user);
    }
  }

  pub fn gateway_refusal_count(&self) -> u64 {
    self.lock().gateway_refusals
  }

  /// How many REST calls `user` made so far, including failed ones.
  pub fn rest_call_count(&self, user: UserId) -> u64 {
    self.lock().rest_calls.get(&user).copied().unwrap_or(0)
  }

  /// The oldest app version the server names (`GET /client-compatibility`); `1.0.0` until set.
  pub fn set_minimum_client_version(&self, version: &str) {
    self.lock().maybe_minimum_client_version = Some(version.to_owned());
  }

  /// While set, a captive portal answers this user's REST calls (hotel Wi-Fi before signing in).
  pub fn set_behind_captive_portal(&self, user: UserId, is_behind: bool) {
    let mut state = self.lock();
    if is_behind {
      state.portal_users.insert(user);
    } else {
      state.portal_users.remove(&user);
    }
  }

  pub fn set_rest_failing(&self, user: UserId, is_failing: bool) {
    let mut state = self.lock();
    if is_failing {
      state.rest_failing_users.insert(user);
    } else {
      state.rest_failing_users.remove(&user);
    }
  }

  /// While set, the server answers this user's REST calls and gateway connects with 503, code
  /// `unavailable` and `Retry-After: retry_after` (a dependency outage, a restart behind the proxy).
  pub fn set_unavailable(&self, user: UserId, retry_after: std::time::Duration) {
    self.lock().unavailable_users.insert(user, retry_after.as_secs());
  }

  /// Ends [`Self::set_unavailable`].
  pub fn clear_unavailable(&self, user: UserId) {
    self.lock().unavailable_users.remove(&user);
  }

  /// While set, the server answers this user's REST calls with 429, code `rate_limited` and
  /// `Retry-After: retry_after` (the rate limit of the device's address).
  pub fn set_rate_limited(&self, user: UserId, retry_after: std::time::Duration) {
    self.lock().rate_limited_users.insert(user, retry_after.as_secs());
  }

  /// Ends [`Self::set_rate_limited`].
  pub fn clear_rate_limited(&self, user: UserId) {
    self.lock().rate_limited_users.remove(&user);
  }

  /// How many gateway connects [`Self::set_unavailable`] answered with 503.
  pub fn unavailable_connects(&self) -> u64 {
    self.lock().unavailable_connects
  }

  /// Serves another identity key for a user, as a server substituting its own would.
  /// Lets `calls` more REST calls of `user` through, then cuts the network: the next call fails as
  /// `cut` says and the user stays offline until [`Self::set_offline`] brings them back.
  pub fn cut_network_after(&self, user: UserId, calls: u32, cut: NetworkCut) {
    self.lock().network_cuts.insert(user, (calls, cut));
  }

  /// Whether a cut armed by [`Self::cut_network_after`] has hit (or none was armed): the calls
  /// since then got through.
  pub fn has_network_cut_hit(&self, user: UserId) -> bool {
    !self.lock().network_cuts.contains_key(&user)
  }

  /// The server's clock now (the system clock plus [`FakeServer::advance_clock`]).
  pub fn server_now_ms(&self) -> i64 {
    self.lock().now_ms()
  }

  /// Moves the server's clock forward (key package expiry). Packages keep the validity they had
  /// left when they were uploaded, measured on this clock: the fake can't make openmls, which
  /// checks lifetimes against the system clock, see the future.
  pub fn advance_clock(&self, by: std::time::Duration) {
    let by_ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
    let mut state = self.lock();
    state.clock_offset_ms = state.clock_offset_ms.saturating_add(by_ms);
  }

  /// How many key bag uploads asked to wake the user's sleeping devices.
  pub fn device_wakes(&self) -> u32 {
    self.lock().device_wakes
  }

  /// From now on the answers' `Date` says the server's clock runs `offset_ms` ahead of the
  /// device's (behind for a negative one): a device whose clock is off by `-offset_ms`.
  pub fn report_clock_offset(&self, offset_ms: i64) {
    self.lock().maybe_reported_clock_offset_ms = Some(offset_ms);
  }

  pub fn expire_sessions(&self) {
    self.lock().sessions.clear();
  }
}

impl FakeServerApi {
  pub(super) async fn answer_client_compatibility(&self) -> Result<ClientCompatibilityResponse, ApiError> {
    Ok(ClientCompatibilityResponse {
      server_version: "1.0.0".into(),
      minimum_client_version: self
        .server
        .lock()
        .maybe_minimum_client_version
        .clone()
        .unwrap_or_else(|| "1.0.0".into()),
    })
  }
}
