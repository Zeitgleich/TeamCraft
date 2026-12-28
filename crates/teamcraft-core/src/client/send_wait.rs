//! Why the outbox waits (#2535). When the server answers 429, refuses with a server error or can't
//! be reached, the messages stay in the outbox and are tried again: after a growing pause, never
//! before the server's `Retry-After`. Once that is more than a blip (a few failed tries, or a wait
//! the server asked for that is longer than a moment), the reason is noted in the store, where the
//! UI's reads find it and show it at the waiting messages (`teamcraft_client_api::send_state`).
//! The first message that goes through ends the wait.
//!
//! The pause lives in memory: a restart, a reconnect or a network change tries at once (the
//! server's `Retry-After` still holds while it lasts). The noted reason survives a restart until
//! the next attempt decides it again.

use std::time::Duration;

use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

use crate::api::{ApiError, MAX_RETRY_AFTER};
use crate::downloads::Downloads;
use crate::error::CoreError;
use crate::records;
use crate::retry::{Jitter, JitterMode, RetryPolicy, millis, server_wait};
use crate::store::{LocalStore, Table};

use super::Client;
use crate::api::ServerApi;

/// Where the noted reason is kept ([`Table::SyncState`]).
const SEND_WAIT_KEY: &str = "send_wait";

/// How the outbox backs off and when it says why. Configurable; see [`Default`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendRetrySettings {
  /// Pause after the second failed try in a row (the first is tried again at once: a lost answer
  /// is no outage); doubles with each further one.
  pub first_pause: Duration,
  /// The pause grows up to this (the server's `Retry-After` may ask for longer).
  pub max_pause: Duration,
  /// Failed tries in a row after which the messages say why they wait.
  pub hint_after_failures: u32,
  /// A pause the server asks for at least this long says why at once.
  pub hint_after_server_wait: Duration,
  /// How the pause is spread; tests that step a clock turn it off.
  pub jitter: JitterMode,
}

/// The outbox's backoff in memory ([`super::Client`] keeps one).
#[derive(Clone, Debug, Default)]
pub(crate) struct SendBackoff {
  /// Failed tries in a row.
  failures: u32,
  /// No try before this (device clock, milliseconds); 0 when nothing waits.
  retry_at_ms: i64,
  /// The part of `retry_at_ms` the server asked for: kept when the network comes back.
  server_retry_at_ms: i64,
  /// What is noted in the store, so it is written only when it changes.
  noted: Noted,
}

/// What [`SendBackoff`] knows of the reason in the store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Noted {
  /// Not read since the start: an earlier run may have left one.
  #[default]
  Unknown,
  Nothing,
  Reason(OutboxWait),
}

/// Why the outbox waits, as noted in the store; the UI shows it as
/// `teamcraft_client_api::send_state::SendWait` (same wire form).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxWait {
  pub reason: OutboxWaitReason,
  /// When the outbox tries again (device clock, milliseconds); unknown while offline.
  #[serde(rename = "retry_at_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_retry_at_ms: Option<i64>,
}

/// What stands in the way of the outbox (`SendWaitReason` in the UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxWaitReason {
  RateLimited,
  ServerUnavailable,
  Unreachable,
  SignInRequired,
  #[serde(other)]
  Unknown,
}

impl Default for SendRetrySettings {
  fn default() -> Self {
    Self {
      first_pause: Duration::from_secs(2),
      max_pause: Duration::from_secs(60),
      // A blip (a lost answer and its immediate retry) passes unseen; the third failure in a row,
      // after the first pause, is worth a word.
      hint_after_failures: 3,
      hint_after_server_wait: Duration::from_secs(5),
      jitter: JitterMode::Equal,
    }
  }
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// The connection came back or the network changed: what waited out a pause after failures goes
  /// on at once. The outbox tries again ([`Self::retry_sends_now`]) and saves to disk that failed on
  /// the outage continue ([`Downloads::network_back`]). Every app's loop calls this for both.
  pub fn network_back(&mut self, downloads: &mut Downloads) {
    self.retry_sends_now();
    downloads.network_back();
  }

  /// The connection came back or the network changed: the outbox tries at once, unless the
  /// server asked it to wait ([`SendBackoff::retry_now`]).
  pub fn retry_sends_now(&mut self) {
    self.send_backoff.retry_now();
  }
}

impl SendBackoff {
  /// Whether the outbox may try now.
  pub(crate) fn is_due(&self, now_ms: i64) -> bool {
    now_ms >= self.retry_at_ms
  }

  /// A try failed with `error`, which says to try later: pauses the outbox and notes why once it is
  /// worth saying. Whether what the UI shows changed.
  pub(crate) fn failed(
    &mut self,
    store: &impl LocalStore,
    settings: &SendRetrySettings,
    now_ms: i64,
    error: &CoreError,
  ) -> Result<bool, CoreError> {
    let maybe_server_wait = server_wait(error).map(|wait| wait.min(MAX_RETRY_AFTER));
    let policy = RetryPolicy::new(settings.first_pause, settings.max_pause).with_jitter(settings.jitter);
    let pause = match self.failures.checked_sub(1) {
      None => Duration::ZERO,
      Some(earlier) => policy.delay(earlier, &mut Jitter::new(OsRng.next_u64()), None),
    };
    let pause = maybe_server_wait.map_or(pause, |server| pause.max(server));
    self.failures = self.failures.saturating_add(1);
    self.retry_at_ms = now_ms.saturating_add(millis(pause));
    self.server_retry_at_ms = maybe_server_wait.map_or(0, |wait| now_ms.saturating_add(millis(wait)));
    let reason = reason_of(error);
    let is_worth_saying = self.failures >= settings.hint_after_failures
      || maybe_server_wait.is_some_and(|wait| wait >= settings.hint_after_server_wait);
    if !is_worth_saying {
      return Ok(false);
    }
    let wait = OutboxWait {
      reason,
      // Offline, the next try comes with the network, not at a time worth naming.
      maybe_retry_at_ms: (reason != OutboxWaitReason::Unreachable).then_some(self.retry_at_ms),
    };
    self.note(store, Some(wait))
  }

  /// A message went through: the wait is over. Whether what the UI shows changed.
  pub(crate) fn succeeded(&mut self, store: &impl LocalStore) -> Result<bool, CoreError> {
    self.failures = 0;
    self.retry_at_ms = 0;
    self.server_retry_at_ms = 0;
    self.note(store, None)
  }

  /// The connection came back or the network changed: try at once, unless the server asked to wait.
  /// The pause starts small again; the reason stays until the next try decides it.
  pub(crate) fn retry_now(&mut self) {
    self.failures = 0;
    self.retry_at_ms = self.server_retry_at_ms;
  }

  /// Notes `maybe_wait` where the UI reads it, if it differs from what is noted.
  fn note(&mut self, store: &impl LocalStore, maybe_wait: Option<OutboxWait>) -> Result<bool, CoreError> {
    let wanted = maybe_wait.map_or(Noted::Nothing, Noted::Reason);
    // Unknown after a start: read what an earlier run noted, so a stale reason is cleared.
    let current = match self.noted {
      Noted::Unknown => noted(store)?.map_or(Noted::Nothing, Noted::Reason),
      known => known,
    };
    self.noted = wanted;
    if current == wanted {
      return Ok(false);
    }
    match maybe_wait {
      Some(wait) => records::put_json(store, Table::SyncState, SEND_WAIT_KEY, &wait)?,
      None => store.delete(Table::SyncState, SEND_WAIT_KEY)?,
    }
    Ok(true)
  }
}

/// Why the outbox waits, as noted in `store`; `None` while messages go out.
pub fn noted(store: &impl LocalStore) -> Result<Option<OutboxWait>, CoreError> {
  records::get_json(store, Table::SyncState, SEND_WAIT_KEY)
}

#[cfg(feature = "ui")]
impl From<OutboxWait> for teamcraft_client_api::send_state::SendWait {
  fn from(wait: OutboxWait) -> Self {
    use teamcraft_client_api::send_state::SendWaitReason;
    Self {
      reason: match wait.reason {
        OutboxWaitReason::RateLimited => SendWaitReason::RateLimited,
        OutboxWaitReason::ServerUnavailable => SendWaitReason::ServerUnavailable,
        OutboxWaitReason::Unreachable => SendWaitReason::Unreachable,
        OutboxWaitReason::SignInRequired => SendWaitReason::SignInRequired,
        OutboxWaitReason::Unknown => SendWaitReason::Unknown,
      },
      maybe_retry_at_ms: wait.maybe_retry_at_ms,
    }
  }
}

/// The reason a failed try names.
fn reason_of(error: &CoreError) -> OutboxWaitReason {
  match error {
    CoreError::Api(api) if api.is_sign_in_required() => OutboxWaitReason::SignInRequired,
    CoreError::Api(api) if api.is_unreachable() => OutboxWaitReason::Unreachable,
    CoreError::Api(ApiError::Status { status: 429, .. }) => OutboxWaitReason::RateLimited,
    CoreError::Api(ApiError::Status { .. }) => OutboxWaitReason::ServerUnavailable,
    _ => OutboxWaitReason::Unreachable,
  }
}

#[cfg(test)]
mod tests {
  use teamcraft_proto::{ErrorBody, ErrorCode};

  use super::*;
  use crate::store::MemoryStore;

  const NOW: i64 = 1_000_000;

  mod backoff {
    use super::*;

    #[test]
    fn the_pause_doubles_with_each_failure() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      assert!(backoff.is_due(NOW));
      fail(&mut backoff, &store, &unreachable());
      assert!(backoff.is_due(NOW), "a lost answer is tried again at once");
      fail(&mut backoff, &store, &unreachable());
      assert!(!backoff.is_due(NOW + 1_999));
      assert!(backoff.is_due(NOW + 2_000));
      fail(&mut backoff, &store, &unreachable());
      assert!(!backoff.is_due(NOW + 3_999));
      assert!(backoff.is_due(NOW + 4_000));
    }

    #[test]
    fn the_pause_never_ends_before_retry_after() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      fail(&mut backoff, &store, &rate_limited(Some(90)));
      // Longer than the backoff's cap: the server's word holds.
      assert!(!backoff.is_due(NOW + 89_999));
      assert!(backoff.is_due(NOW + 90_000));
    }

    #[test]
    fn a_hostile_retry_after_is_capped() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      fail(&mut backoff, &store, &rate_limited(Some(7 * 24 * 60 * 60)));
      assert!(backoff.is_due(NOW + millis(MAX_RETRY_AFTER)));
    }

    #[test]
    fn the_network_coming_back_tries_at_once_but_keeps_retry_after() {
      let store = MemoryStore::default();
      let mut offline = SendBackoff::default();
      fail(&mut offline, &store, &unreachable());
      offline.retry_now();
      assert!(offline.is_due(NOW));
      let mut limited = SendBackoff::default();
      fail(&mut limited, &store, &rate_limited(Some(30)));
      limited.retry_now();
      assert!(!limited.is_due(NOW + 29_999));
      assert!(limited.is_due(NOW + 30_000));
    }

    #[test]
    fn a_success_ends_the_pause() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      fail(&mut backoff, &store, &rate_limited(Some(30)));
      assert!(backoff.succeeded(&store).unwrap());
      assert!(backoff.is_due(NOW));
      assert_eq!(noted(&store).unwrap(), None);
    }
  }

  mod hint {
    use super::*;

    #[test]
    fn a_blip_without_retry_after_is_not_worth_saying() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      assert!(!fail(&mut backoff, &store, &unreachable()));
      assert!(!fail(&mut backoff, &store, &unreachable()));
      assert_eq!(noted(&store).unwrap(), None);
    }

    #[test]
    fn the_third_failure_says_why() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      fail(&mut backoff, &store, &unreachable());
      fail(&mut backoff, &store, &unreachable());
      assert!(fail(&mut backoff, &store, &unreachable()));
      assert_eq!(
        noted(&store).unwrap(),
        Some(OutboxWait {
          reason: OutboxWaitReason::Unreachable,
          maybe_retry_at_ms: None,
        })
      );
    }

    #[test]
    fn a_long_retry_after_says_why_at_once_with_the_time() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      assert!(fail(&mut backoff, &store, &rate_limited(Some(30))));
      assert_eq!(
        noted(&store).unwrap(),
        Some(OutboxWait {
          reason: OutboxWaitReason::RateLimited,
          maybe_retry_at_ms: Some(NOW + 30_000),
        })
      );
    }

    #[test]
    fn a_short_retry_after_waits_for_the_third_failure() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      assert!(!fail(&mut backoff, &store, &rate_limited(Some(1))));
      assert!(!fail(&mut backoff, &store, &rate_limited(Some(1))));
      assert!(fail(&mut backoff, &store, &rate_limited(Some(1))));
      assert_eq!(
        noted(&store).unwrap().map(|wait| wait.reason),
        Some(OutboxWaitReason::RateLimited)
      );
    }

    #[test]
    fn the_reason_follows_the_error() {
      assert_eq!(reason_of(&rate_limited(None)), OutboxWaitReason::RateLimited);
      assert_eq!(reason_of(&unreachable()), OutboxWaitReason::Unreachable);
      assert_eq!(reason_of(&status(503)), OutboxWaitReason::ServerUnavailable);
      assert_eq!(reason_of(&status(500)), OutboxWaitReason::ServerUnavailable);
      assert_eq!(
        reason_of(&CoreError::Api(ApiError::Status {
          status: 502,
          maybe_body: None,
          maybe_retry_after: None,
        })),
        OutboxWaitReason::Unreachable
      );
      assert_eq!(reason_of(&status(401)), OutboxWaitReason::SignInRequired);
    }

    #[test]
    fn a_stale_reason_from_an_earlier_run_is_cleared() {
      let store = MemoryStore::default();
      let mut earlier = SendBackoff::default();
      fail(&mut earlier, &store, &rate_limited(Some(30)));
      let mut restarted = SendBackoff::default();
      assert!(restarted.succeeded(&store).unwrap());
      assert_eq!(noted(&store).unwrap(), None);
      // Nothing noted, nothing changed.
      assert!(!restarted.succeeded(&store).unwrap());
    }

    #[test]
    fn an_unchanged_reason_is_not_written_again() {
      let store = MemoryStore::default();
      let mut backoff = SendBackoff::default();
      fail(&mut backoff, &store, &unreachable());
      fail(&mut backoff, &store, &unreachable());
      assert!(fail(&mut backoff, &store, &unreachable()));
      assert!(!fail(&mut backoff, &store, &unreachable()));
    }
  }

  fn fail(backoff: &mut SendBackoff, store: &MemoryStore, error: &CoreError) -> bool {
    let settings = SendRetrySettings {
      jitter: JitterMode::None,
      ..SendRetrySettings::default()
    };
    backoff.failed(store, &settings, NOW, error).unwrap()
  }

  fn unreachable() -> CoreError {
    CoreError::Api(ApiError::Network("connection refused".into()))
  }

  fn rate_limited(maybe_secs: Option<u64>) -> CoreError {
    CoreError::Api(ApiError::Status {
      status: 429,
      maybe_body: Some(ErrorBody::new(ErrorCode::RateLimited, "slow down")),
      maybe_retry_after: maybe_secs.map(Duration::from_secs),
    })
  }

  fn status(status: u16) -> CoreError {
    CoreError::Api(ApiError::Status {
      status,
      maybe_body: Some(ErrorBody::new(ErrorCode::Unavailable, "later")),
      maybe_retry_after: None,
    })
  }
}
