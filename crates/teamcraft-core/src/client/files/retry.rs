//! When a failed upload is tried again: the backoff, what stalls a file and why, and slot expiry.

use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

use teamcraft_proto::{AttachmentId, ErrorCode};

use crate::error::CoreError;
use crate::retry::{Jitter, JitterMode, RetryPolicy, millis};

use super::is_status;

/// An announced attachment that the file's ciphertext goes into.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSlot {
  pub attachment_id: AttachmentId,
  pub upload_url: String,
  /// The announced ciphertext size; the presigned URL accepts exactly this many bytes.
  pub size_bytes: u64,
  /// When the presigned URL stops working, by the server's clock. Absent in slots stored before it
  /// was kept.
  #[serde(rename = "expires_at_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_expires_at_ms: Option<i64>,
}

/// Failed attempts of one file since it was queued or the user retried it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UploadRetry {
  /// Not failed yet: due right away.
  #[default]
  Fresh,
  /// Failed `attempts` times; not tried again before `retry_at_ms` (client clock: it only spaces
  /// out retries).
  Waiting {
    attempts: u32,
    retry_at_ms: i64,
    #[serde(default, skip_serializing_if = "RetryCause::is_network")]
    cause: RetryCause,
  },
  /// Stopped retrying at the usual pace and says so, with a "Retry" for the user
  /// ([`retry_upload`]). Still tried now and then, so an outage that ends sends the file
  /// without anybody having to notice.
  Stalled {
    attempts: u32,
    #[serde(default, skip_serializing_if = "RetryCause::is_network")]
    cause: RetryCause,
    /// When it is tried again by itself (client clock). Absent in records stored before this was
    /// kept: tried at once, and from then on it is set.
    #[serde(rename = "retry_at_ms", default, skip_serializing_if = "Option::is_none")]
    maybe_retry_at_ms: Option<i64>,
  },
}

/// Why the last attempt of a file failed, so a stalled file can say so (#742).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryCause {
  /// The transfer or the server failed (also every record stored before causes were kept).
  #[default]
  Network,
  /// The file storage answered "unavailable" (503), directly or through the server: an outage of
  /// the storage provider that a later retry gets through.
  StorageUnavailable,
}

/// How uploads and downloads that failed on the network are retried, on the shared policy
/// ([`crate::retry`], #743). Configurable; by default an upload is shown as stopped after about a
/// minute of failures (2, 4, 8, 16 and 32 seconds apart, each spread by jitter so devices that lost
/// the storage together don't come back together), with why and a "Retry" (#742). It goes on being
/// tried every few minutes, so nobody has to press it once an outage is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadRetrySettings {
  /// Wait after the first failed attempt; doubles with each further one.
  pub retry_after: std::time::Duration,
  /// The wait between attempts grows up to this.
  pub retry_max: std::time::Duration,
  /// Failed attempts after which the file is shown as stopped, with "Retry".
  pub max_attempts: u32,
  /// How often a stopped upload is still tried by itself (spread by the jitter).
  pub stalled_retry_every: std::time::Duration,
  /// How the wait is spread; tests that step a clock by the backoff turn it off.
  pub jitter: JitterMode,
}

impl Default for UploadRetrySettings {
  fn default() -> Self {
    Self {
      retry_after: std::time::Duration::from_secs(2),
      retry_max: std::time::Duration::from_secs(60),
      max_attempts: 6,
      stalled_retry_every: std::time::Duration::from_secs(5 * 60),
      jitter: JitterMode::Equal,
    }
  }
}

impl UploadSlot {
  /// Whether the upload URL no longer works. Only ever asked of a slot waiting for a retry; with
  /// this device's clock running ahead, the next attempt merely announces a new slot.
  pub(super) fn has_expired(&self, now_ms: i64) -> bool {
    self
      .maybe_expires_at_ms
      .is_some_and(|expires_at| now_ms >= expires_at)
  }
}

impl UploadRetry {
  pub fn is_stalled(&self) -> bool {
    matches!(self, Self::Stalled { .. })
  }

  pub fn failed_attempts(&self) -> u32 {
    match self {
      Self::Fresh => 0,
      Self::Waiting { attempts, .. } | Self::Stalled { attempts, .. } => *attempts,
    }
  }

  /// Why it stalled, once it did.
  pub fn stall_cause(&self) -> Option<RetryCause> {
    match self {
      Self::Stalled { cause, .. } => Some(*cause),
      Self::Fresh | Self::Waiting { .. } => None,
    }
  }

  /// Whether an attempt may run at `now_ms`.
  pub fn is_due(&self, now_ms: i64) -> bool {
    match self {
      Self::Fresh => true,
      Self::Waiting { retry_at_ms, .. } => now_ms >= *retry_at_ms,
      Self::Stalled {
        maybe_retry_at_ms, ..
      } => maybe_retry_at_ms.is_none_or(|retry_at_ms| now_ms >= retry_at_ms),
    }
  }

  /// Counts a failed attempt: the next one waits with exponential backoff, and after
  /// [`UploadRetrySettings::max_attempts`] the file stalls, keeping `cause` for the user and being
  /// tried only every [`UploadRetrySettings::stalled_retry_every`].
  pub fn record_failure(&mut self, now_ms: i64, settings: &UploadRetrySettings, cause: RetryCause) {
    self.record_failure_after(now_ms, settings, cause, None);
  }

  /// [`Self::record_failure`] for an answer that said when to come back (`Retry-After`, #749): the
  /// next attempt waits at least that long, but never longer than
  /// [`UploadRetrySettings::retry_max`], so a hostile or misconfigured server can't park a file.
  pub fn record_failure_after(
    &mut self,
    now_ms: i64,
    settings: &UploadRetrySettings,
    cause: RetryCause,
    maybe_server_wait: Option<std::time::Duration>,
  ) {
    let attempts = match self {
      Self::Fresh => 1,
      Self::Waiting { attempts, .. } | Self::Stalled { attempts, .. } => attempts.saturating_add(1),
    };
    if attempts >= settings.max_attempts {
      let policy = RetryPolicy::new(settings.stalled_retry_every, settings.stalled_retry_every)
        .with_jitter(settings.jitter);
      let wait = millis(policy.delay(0, &mut Jitter::new(OsRng.next_u64()), maybe_server_wait));
      *self = Self::Stalled {
        attempts,
        cause,
        maybe_retry_at_ms: Some(now_ms.saturating_add(wait)),
      };
      return;
    }
    let policy = RetryPolicy::new(settings.retry_after, settings.retry_max).with_jitter(settings.jitter);
    let wait = millis(policy.delay(
      attempts.saturating_sub(1),
      &mut Jitter::new(OsRng.next_u64()),
      maybe_server_wait,
    ));
    *self = Self::Waiting {
      attempts,
      retry_at_ms: now_ms.saturating_add(wait),
      cause,
    };
  }

  pub(super) fn is_fresh(&self) -> bool {
    *self == Self::Fresh
  }
}

impl RetryCause {
  /// What `error` says about the attempt: 502, 503 and 504 (the storage or a gateway in front of it
  /// answers for an upload sent straight to it) or the server's `unavailable` code mean the storage
  /// or the server is down for a while; anything else counts as a network failure.
  pub fn of(error: &CoreError) -> Self {
    match error {
      CoreError::Api(api)
        if [502, 503, 504].into_iter().any(|status| is_status(api, status))
          || api.error_code() == Some(&ErrorCode::Unavailable) =>
      {
        Self::StorageUnavailable
      },
      _ => Self::Network,
    }
  }

  fn is_network(&self) -> bool {
    *self == Self::Network
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use teamcraft_proto::Base64Bytes;

  use crate::api::ApiError;

  use super::super::{PendingFile, UploadSource};

  mod upload_retry {
    use super::*;

    fn no_jitter() -> UploadRetrySettings {
      UploadRetrySettings {
        jitter: JitterMode::None,
        ..UploadRetrySettings::default()
      }
    }

    #[test]
    fn jitter_spreads_the_wait_between_half_and_all_of_the_backoff() {
      let settings = UploadRetrySettings::default();
      let waits: std::collections::HashSet<i64> = (0..40)
        .map(|_| {
          let mut retry = UploadRetry::default();
          retry.record_failure(0, &settings, RetryCause::StorageUnavailable);
          match retry {
            UploadRetry::Waiting { retry_at_ms, .. } => retry_at_ms,
            other => panic!("still retrying: {other:?}"),
          }
        })
        .collect();
      assert!(
        waits.iter().all(|wait| (1_000..=2_000).contains(wait)),
        "first wait of 2 s, half to all of it: {waits:?}"
      );
      assert!(waits.len() > 1, "devices don't all come back at the same moment");
    }

    #[test]
    fn waits_double_up_to_the_ceiling_and_stop_at_the_cap() {
      let settings = UploadRetrySettings {
        retry_after: std::time::Duration::from_secs(2),
        retry_max: std::time::Duration::from_secs(10),
        max_attempts: 5,
        stalled_retry_every: std::time::Duration::from_secs(300),
        jitter: JitterMode::None,
      };
      let mut retry = UploadRetry::default();
      assert!(retry.is_due(0));
      let waits: Vec<i64> = (0..4)
        .map(|_| {
          retry.record_failure(1_000, &settings, RetryCause::Network);
          let UploadRetry::Waiting { retry_at_ms, .. } = retry else {
            panic!("still retrying: {retry:?}");
          };
          retry_at_ms - 1_000
        })
        .collect();
      assert_eq!(
        waits,
        vec![2_000, 4_000, 8_000, 10_000],
        "doubling up to the ceiling"
      );
      assert!(!retry.is_due(10_999));
      assert!(retry.is_due(11_000));
      retry.record_failure(1_000, &settings, RetryCause::Network);
      assert_eq!(
        retry,
        UploadRetry::Stalled {
          attempts: 5,
          cause: RetryCause::Network,
          maybe_retry_at_ms: Some(301_000),
        }
      );
      assert!(!retry.is_due(300_999), "a stalled file is left alone for a while");
      assert!(retry.is_due(301_000), "and then tried again by itself");
    }

    #[test]
    fn the_defaults_give_up_after_about_a_minute_never_endlessly() {
      let settings = no_jitter();
      let mut retry = UploadRetry::default();
      let mut now = 0;
      let mut waited = 0;
      while let UploadRetry::Fresh | UploadRetry::Waiting { .. } = retry {
        retry.record_failure(now, &settings, RetryCause::StorageUnavailable);
        if let UploadRetry::Waiting { retry_at_ms, .. } = retry {
          waited += retry_at_ms - now;
          now = retry_at_ms;
        }
      }
      assert_eq!(retry.failed_attempts(), settings.max_attempts);
      assert_eq!(waited, 62_000, "2 + 4 + 8 + 16 + 32 seconds");
      assert_eq!(retry.stall_cause(), Some(RetryCause::StorageUnavailable));
    }

    #[test]
    fn the_servers_retry_after_is_honoured_but_capped() {
      let settings = no_jitter();
      let wait_after = |maybe_server_wait: Option<u64>| {
        let mut retry = UploadRetry::default();
        retry.record_failure_after(
          0,
          &settings,
          RetryCause::StorageUnavailable,
          maybe_server_wait.map(std::time::Duration::from_secs),
        );
        match retry {
          UploadRetry::Waiting { retry_at_ms, .. } => retry_at_ms,
          other => panic!("still retrying: {other:?}"),
        }
      };
      assert_eq!(wait_after(None), 2_000, "the backoff alone");
      assert_eq!(wait_after(Some(30)), 30_000, "the server asked for 30 s");
      assert_eq!(wait_after(Some(1)), 2_000, "never sooner than the backoff");
      assert_eq!(wait_after(Some(3_600)), 60_000, "never longer than retry_max");
    }

    #[test]
    fn the_last_cause_is_the_one_the_stall_shows() {
      let settings = UploadRetrySettings {
        max_attempts: 2,
        ..UploadRetrySettings::default()
      };
      let mut retry = UploadRetry::default();
      retry.record_failure(0, &settings, RetryCause::StorageUnavailable);
      assert_eq!(retry.stall_cause(), None, "still retrying");
      retry.record_failure(0, &settings, RetryCause::Network);
      assert_eq!(retry.stall_cause(), Some(RetryCause::Network));
    }

    #[test]
    fn a_503_or_the_unavailable_code_is_the_storage_being_down() {
      let unavailable = CoreError::Api(ApiError::status(503, ErrorCode::Unavailable, "storage"));
      assert_eq!(RetryCause::of(&unavailable), RetryCause::StorageUnavailable);
      let bare_503 = CoreError::Api(ApiError::Status {
        status: 503,
        maybe_body: None,
        maybe_retry_after: None,
      });
      assert_eq!(RetryCause::of(&bare_503), RetryCause::StorageUnavailable);
      let conflict = CoreError::Api(ApiError::status(409, ErrorCode::Conflict, "not uploaded"));
      assert_eq!(RetryCause::of(&conflict), RetryCause::Network);
      let offline = CoreError::Api(ApiError::Network("reset".into()));
      assert_eq!(RetryCause::of(&offline), RetryCause::Network);
    }

    #[test]
    fn a_stalled_file_keeps_being_tried_and_stays_stalled_while_it_fails() {
      let settings = UploadRetrySettings {
        max_attempts: 1,
        ..no_jitter()
      };
      let mut retry = UploadRetry::default();
      retry.record_failure(0, &settings, RetryCause::StorageUnavailable);
      assert!(retry.is_stalled());
      retry.record_failure(300_000, &settings, RetryCause::StorageUnavailable);
      assert_eq!(
        retry,
        UploadRetry::Stalled {
          attempts: 2,
          cause: RetryCause::StorageUnavailable,
          maybe_retry_at_ms: Some(600_000),
        },
        "the state does not change under the user while it is tried"
      );
    }

    #[test]
    fn a_stalled_file_waits_longer_when_the_server_asks_but_at_most_the_ceiling() {
      let settings = UploadRetrySettings {
        max_attempts: 1,
        ..no_jitter()
      };
      let retry_at = |server_wait| {
        let mut retry = UploadRetry::default();
        retry.record_failure_after(0, &settings, RetryCause::StorageUnavailable, Some(server_wait));
        match retry {
          UploadRetry::Stalled {
            maybe_retry_at_ms, ..
          } => maybe_retry_at_ms,
          other => panic!("stalled: {other:?}"),
        }
      };
      assert_eq!(retry_at(std::time::Duration::from_secs(30)), Some(300_000));
      assert_eq!(
        retry_at(std::time::Duration::from_secs(3_600)),
        Some(300_000),
        "a hostile server can't park the file"
      );
    }

    #[test]
    fn gateway_errors_in_front_of_the_storage_count_as_storage_outages() {
      let status = |status| {
        CoreError::Api(ApiError::Status {
          status,
          maybe_body: None,
          maybe_retry_after: None,
        })
      };
      for outage in [502, 503, 504] {
        assert_eq!(
          RetryCause::of(&status(outage)),
          RetryCause::StorageUnavailable,
          "{outage}"
        );
      }
      for other in [500, 403, 409] {
        assert_eq!(RetryCause::of(&status(other)), RetryCause::Network, "{other}");
      }
    }

    #[test]
    fn stored_slots_without_an_expiry_are_used_as_before() {
      let older: UploadSlot = serde_json::from_value(serde_json::json!({
        "attachment_id": "1",
        "upload_url": "https://storage.example.com/a",
        "size_bytes": 1,
      }))
      .expect("an older slot parses");
      assert!(!older.has_expired(i64::MAX));
      let slot = UploadSlot {
        maybe_expires_at_ms: Some(1_000),
        ..older
      };
      assert!(!slot.has_expired(999));
      assert!(slot.has_expired(1_000));
    }

    #[test]
    fn stored_retries_without_a_cause_still_read_and_keep_their_form() {
      let older: UploadRetry =
        serde_json::from_str(r#"{"state":"stalled","attempts":8}"#).expect("an older record parses");
      assert_eq!(older.stall_cause(), Some(RetryCause::Network));
      assert_eq!(
        serde_json::to_string(&older).expect("serialize"),
        r#"{"state":"stalled","attempts":8}"#
      );
      assert!(
        older.is_due(0),
        "a file that stopped before this version tries again"
      );
      let unavailable = UploadRetry::Stalled {
        attempts: 6,
        cause: RetryCause::StorageUnavailable,
        maybe_retry_at_ms: None,
      };
      assert_eq!(
        serde_json::to_string(&unavailable).expect("serialize"),
        r#"{"state":"stalled","attempts":6,"cause":"storage_unavailable"}"#
      );
    }

    #[test]
    fn a_video_duration_is_stored_and_older_files_have_none() {
      let mut file: PendingFile = serde_json::from_value(serde_json::json!({
        "file_name": "a.mp4",
        "media_type": "video/mp4",
        "source": { "kind": "bytes", "bytes": "YQ==" },
        "size_bytes": 1,
      }))
      .unwrap();
      assert_eq!(file.maybe_duration_ms, None, "stored before the field existed");
      assert!(serde_json::to_value(&file).unwrap().get("duration_ms").is_none());
      file.maybe_duration_ms = Some(12_500);
      let json = serde_json::to_value(&file).unwrap();
      assert_eq!(json["duration_ms"], 12_500);
      let again: PendingFile = serde_json::from_value(json).unwrap();
      assert_eq!(again.maybe_duration_ms, Some(12_500));
    }

    #[test]
    fn a_fresh_retry_is_not_stored() {
      let file = PendingFile::new(
        "a.txt".into(),
        "text/plain".into(),
        UploadSource::Bytes {
          bytes: Base64Bytes::new(b"a".to_vec()),
        },
        1,
      );
      let json = serde_json::to_value(&file).unwrap();
      assert!(json.get("retry").is_none() && json.get("slot").is_none());
      // Files queued by an older version have neither.
      let old: PendingFile = serde_json::from_value(serde_json::json!({
        "file_name": "a.txt", "media_type": "text/plain", "size_bytes": 1,
        "source": { "kind": "bytes", "bytes": "YQ==" }
      }))
      .unwrap();
      assert_eq!(old, file);
    }
  }
}
