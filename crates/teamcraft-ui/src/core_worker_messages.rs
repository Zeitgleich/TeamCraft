//! The messages between the page and its core's worker (`core_worker`, issue #2363): JSON strings,
//! since both ends are the same build (the worker runs the page's own module).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use teamcraft_client_api::failure::FailureKind;
use teamcraft_proto::{Base64Bytes, CallJoinTokenResponse, DeviceId, ErrorCode, GatewayEvent, UserId};

use crate::store_opening::StoreOpening;

/// Messages to the worker (JSON strings; both ends are the same build).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ToWorker {
  Start {
    user: UserId,
    server_url: String,
    maybe_token: Option<String>,
    maybe_id_token: Option<String>,
    is_bound: bool,
    is_visible: bool,
    was_store_ready: bool,
  },
  Call {
    id: u64,
    command: String,
    args: Value,
  },
  Token {
    token: String,
    maybe_id_token: Option<String>,
    is_bound: bool,
  },
  Visible {
    is_visible: bool,
  },
  /// The page is hidden, frozen or closing: save now.
  WriteNow,
}

/// Messages to the page.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ToPage {
  Started,
  Unsupported {
    reason: String,
  },
  /// Sent by `core-worker.js` when the module didn't instantiate.
  BootFailed {
    error: String,
  },
  Answer {
    id: u64,
    result: Result<Value, String>,
  },
  Changed {
    is_local: bool,
  },
  StoreOpening {
    maybe_opening: Option<StoreOpening>,
  },
  Failure {
    kind: FailureTag,
    detail: String,
  },
  StoreReady,
  WantsIdToken,
  WantsToken,
  /// A line of the worker's redacted debug log, for the page's reports and console (#2397).
  Log {
    line: String,
  },
  /// The worker's core panicked (its instance ends); the page reports it (#2397).
  Panic {
    panic: Box<teamcraft_client_api::crash_reporting::PendingPanic>,
  },
  /// A call event of the gateway (start, update, end, ring) for the page's calls (#2397).
  CallEvent {
    event: Box<GatewayEvent>,
  },
}

/// What the page's calls get of `core_prepare_call` from a core in the worker (e2ee.md §8,
/// #2397): the join token and the call's verified devices, not the signer: the device key stays
/// in the worker, which signs the call key bindings itself (`core_sign_call_key`).
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) struct PreparedCallJson {
  pub(crate) join: CallJoinTokenResponse,
  pub(crate) user_id: UserId,
  pub(crate) device_id: DeviceId,
  /// [`teamcraft_crypto::identity::VerifiedDevice::to_bytes_verified`] of each.
  pub(crate) devices: Vec<Base64Bytes>,
  /// The recorder and notetaker bots: they come and go silently (#2493).
  #[serde(default)]
  pub(crate) bot_users: Vec<UserId>,
}

/// [`FailureKind`] as far as the core's background commands report it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailureTag {
  Server(ErrorCode),
  Network,
  CaptivePortal,
  UntrustedCertificate,
  MustUpdate,
  NotSetUp,
  Other,
}

impl From<FailureTag> for FailureKind {
  fn from(tag: FailureTag) -> Self {
    match tag {
      FailureTag::Server(code) => Self::Server(code),
      FailureTag::Network => Self::Network,
      FailureTag::CaptivePortal => Self::CaptivePortal,
      FailureTag::UntrustedCertificate => Self::UntrustedCertificate,
      FailureTag::MustUpdate => Self::MustUpdate,
      FailureTag::NotSetUp => Self::NotSetUp,
      FailureTag::Other => Self::Other,
    }
  }
}

impl FailureTag {
  /// The tag of `kind`; kinds the core's background commands never report go as `Other`.
  pub(crate) fn of(kind: &FailureKind) -> Self {
    match kind {
      FailureKind::Server(code) => Self::Server(code.clone()),
      FailureKind::Network => Self::Network,
      FailureKind::CaptivePortal => Self::CaptivePortal,
      FailureKind::UntrustedCertificate => Self::UntrustedCertificate,
      FailureKind::MustUpdate => Self::MustUpdate,
      FailureKind::NotSetUp => Self::NotSetUp,
      _ => Self::Other,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn messages_to_the_worker_are_tagged_json() {
    let json = serde_json::to_value(ToWorker::Visible { is_visible: false }).unwrap();
    assert_eq!(
      json,
      serde_json::json!({ "type": "visible", "is_visible": false })
    );
    let json = serde_json::to_value(ToWorker::WriteNow).unwrap();
    assert_eq!(json, serde_json::json!({ "type": "write_now" }));
  }

  #[test]
  fn answers_carry_the_result() {
    let answer = ToPage::Answer {
      id: 7,
      result: Err("refused".to_owned()),
    };
    let json = serde_json::to_string(&answer).unwrap();
    let ToPage::Answer { id, result } = serde_json::from_str(&json).unwrap() else {
      panic!("not an answer: {json}");
    };
    assert_eq!((id, result), (7, Err("refused".to_owned())));
  }

  #[test]
  fn background_failures_keep_their_wording() {
    for kind in [
      FailureKind::Server(ErrorCode::from("channel_not_found".to_owned())),
      FailureKind::Network,
      FailureKind::CaptivePortal,
      FailureKind::UntrustedCertificate,
      FailureKind::MustUpdate,
      FailureKind::NotSetUp,
      FailureKind::Other,
    ] {
      assert_eq!(FailureKind::from(FailureTag::of(&kind)), kind);
    }
  }
}
