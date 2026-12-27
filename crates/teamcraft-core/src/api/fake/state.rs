//! Helpers on the fake server's state that several areas share.

use teamcraft_proto::{ErrorBody, ErrorCode, Id, UserId, UserSummary};

use super::{Device, NetworkCut, State, snowflake};
use crate::api::ApiError;
use crate::clock::{Clock, SystemClock};

impl State {
  /// Time-sortable like the server's: the server's clock in the time bits, so clients reading an
  /// ID's time get the server's time.
  pub(super) fn next_id<T: Id>(&mut self) -> T {
    let shift = teamcraft_proto::SNOWFLAKE_SEQUENCE_BITS + teamcraft_proto::SNOWFLAKE_WORKER_BITS;
    let since_epoch = self
      .now_ms()
      .saturating_sub(teamcraft_proto::SNOWFLAKE_EPOCH_MS)
      .max(0);
    self.next_id = self.next_id.saturating_add(1).max(since_epoch << shift);
    T::from_snowflake(snowflake(self.next_id))
  }

  /// The ID the next created object gets, minus one: "everything created so far".
  pub(super) fn peek_id(&self) -> i64 {
    self.next_id
  }

  pub(super) fn user(&self, user: UserId) -> Result<&UserSummary, ApiError> {
    self
      .users
      .get(&user)
      .ok_or_else(|| ApiError::status(404, ErrorCode::UserNotFound, "unknown user"))
  }

  /// Counts a call against the user's armed network cut; returns the cut when it hits this call
  /// (the user is offline from then on).
  pub(super) fn take_network_cut(&mut self, user: UserId) -> Option<NetworkCut> {
    let (calls_left, cut) = self.network_cuts.get_mut(&user)?;
    if *calls_left > 0 {
      *calls_left -= 1;
      return None;
    }
    let cut = *cut;
    self.network_cuts.remove(&user);
    self.offline_users.insert(user);
    Some(cut)
  }

  /// The server's clock: the system clock plus [`FakeServer::advance_clock`].
  pub(super) fn now_ms(&self) -> i64 {
    SystemClock.now_ms().saturating_add(self.clock_offset_ms)
  }

  pub(super) fn devices_of(&self, user: UserId) -> impl Iterator<Item = &Device> {
    self.devices.values().filter(move |device| device.user == user)
  }

  /// The 503 the server gives `user` while [`FakeServer::set_unavailable`] holds.
  pub(super) fn unavailable_answer(&self, user: UserId) -> Option<ApiError> {
    if let Some(retry_after_secs) = self.rate_limited_users.get(&user).copied() {
      return Some(ApiError::Status {
        status: 429,
        maybe_body: Some(
          ErrorBody::new(ErrorCode::RateLimited, "fake server: too many requests")
            .with_retry_after_secs(retry_after_secs),
        ),
        maybe_retry_after: Some(std::time::Duration::from_secs(retry_after_secs)),
      });
    }
    let retry_after_secs = *self.unavailable_users.get(&user)?;
    Some(ApiError::Status {
      status: 503,
      maybe_body: Some(
        ErrorBody::new(ErrorCode::Unavailable, "fake server: a dependency is down")
          .with_retry_after_secs(retry_after_secs),
      ),
      // The server sends it as a header too.
      maybe_retry_after: Some(std::time::Duration::from_secs(retry_after_secs)),
    })
  }
}
