//! Free/busy (docs/calendar.md §6.3): the times a user's apps publish from the user's calendars,
//! without titles and without calendar IDs, so colleagues can find a time and the server can show
//! "in a meeting". A series is published once, with its rule, and the server expands it.
//!
//! The apps publish one replace-set per *source*: an opaque key a user's devices derive for one of
//! the user's calendars. The server learns neither which calendar a source is nor anything about an
//! entry but its times and how it counts (busy, tentative, out of office). The signed policy
//! `calendar_free_busy` turns publishing off; then the server keeps none.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, de};
use utoipa::ToSchema;

use crate::wire_enum::wire_enum;
use crate::{UnixMillis, UserId};

/// Default of `[limits] max_busy_sources_per_user`: sources (calendars) one user publishes.
pub const DEFAULT_MAX_BUSY_SOURCES_PER_USER: u32 = 50;
/// Default of `[limits] max_busy_records_per_user`: records over all of a user's sources.
pub const DEFAULT_MAX_BUSY_RECORDS_PER_USER: u32 = 5_000;
/// Default of `[limits] max_busy_record_dates`: left-out plus extra occurrences of one record.
pub const DEFAULT_MAX_BUSY_RECORD_DATES: u32 = 500;
/// Default of `[limits] max_free_busy_users`: people one `GET /free-busy` asks about.
pub const DEFAULT_MAX_FREE_BUSY_USERS: u32 = 50;
/// Default of `[limits] max_free_busy_range_days`: the longest range one `GET /free-busy` covers.
pub const DEFAULT_MAX_FREE_BUSY_RANGE_DAYS: u32 = 62;
/// Longest occurrence a record may describe: two weeks of holiday is fine, a year isn't a busy time.
pub const MAX_BUSY_DURATION_SECS: u32 = 92 * 24 * 60 * 60;
/// Longest recurrence rule text of a record.
pub const MAX_BUSY_RULE_CHARS: usize = 512;

wire_enum! {
  /// How a time counts (docs/calendar.md §10.2 "Show as"). Entries shown as free are never published.
  #[derive(Default)]
  pub enum BusyKind {
    Tentative => "tentative",
    #[default]
    Busy => "busy",
    OutOfOffice => "out_of_office",
  }
}

/// A source of busy records: opaque to the server. A user's apps derive the same key for the same
/// calendar, so their devices replace each other's sets instead of adding up. 1 to 64 characters of
/// `A-Z a-z 0-9 - _`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct BusySourceKey(String);

/// One record inside a source, unique there and opaque to the server. Same alphabet as
/// [`BusySourceKey`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct BusyRecordKey(String);

/// One busy time, or a series of them.
///
/// `start` is a wall-clock time (`2026-12-07T09:00:00`) in `zone` (an IANA name, or `UTC`); a
/// series repeats on that wall clock across daylight-saving changes. Each occurrence lasts
/// `duration_secs`. `excluded` and `extra` are occurrence starts in the same form and zone
/// (`EXDATE`, `RDATE`). A whole-day entry is published from midnight to midnight in the user's zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BusyRecord {
  pub id: BusyRecordKey,
  #[serde(default)]
  pub kind: BusyKind,
  pub start: String,
  pub zone: String,
  pub duration_secs: u32,
  /// An RFC 5545 `RRULE` value (without `RRULE:`); none for a single time.
  #[serde(rename = "rule", default, skip_serializing_if = "Option::is_none")]
  pub maybe_rule: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub excluded: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub extra: Vec<String>,
}

/// `PUT /api/v1/me/busy-records/{source}`: the whole set of one source, replacing what was there.
/// An empty set removes the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PutBusyRecordsRequest {
  pub records: Vec<BusyRecord>,
}

/// One source with its records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BusySource {
  pub source: BusySourceKey,
  pub records: Vec<BusyRecord>,
}

/// `GET /api/v1/me/busy-records`: what the caller's devices published, so a device can drop sources
/// no calendar of the user maps to any more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListBusyRecordsResponse {
  pub sources: Vec<BusySource>,
}

/// Query of `GET /api/v1/free-busy`: comma-separated user IDs and a range in Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FreeBusyQuery {
  pub users: String,
  pub from: i64,
  pub to: i64,
}

/// `GET /api/v1/free-busy`: when each asked-for user is busy in the range, from their published
/// busy records and the meetings they organize or didn't decline. Every asked-for user is listed,
/// in the order asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FreeBusyResponse {
  pub users: Vec<UserFreeBusy>,
}

/// One user's busy periods, soonest first; overlapping periods of the same kind are merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserFreeBusy {
  pub user_id: UserId,
  pub periods: Vec<BusyPeriod>,
  /// A series had more occurrences than one expansion looks at: later periods may be missing.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_truncated: bool,
}

/// One busy period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BusyPeriod {
  pub starts_at: UnixMillis,
  pub ends_at: UnixMillis,
  pub kind: BusyKind,
}

/// A source or record key that isn't 1 to 64 characters of `A-Z a-z 0-9 - _`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a busy source or record key is 1 to 64 characters of A-Z a-z 0-9 - _")]
pub struct BusyKeyError;

macro_rules! busy_key {
  ($name:ident) => {
    impl $name {
      pub const MAX_LEN: usize = 64;

      pub fn parse(value: &str) -> Result<Self, BusyKeyError> {
        let is_valid = !value.is_empty()
          && value.len() <= Self::MAX_LEN
          && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if is_valid {
          Ok(Self(value.to_owned()))
        } else {
          Err(BusyKeyError)
        }
      }

      pub fn as_str(&self) -> &str {
        &self.0
      }
    }

    impl fmt::Display for $name {
      fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
      }
    }

    impl<'de> Deserialize<'de> for $name {
      fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(de::Error::custom)
      }
    }

    impl utoipa::PartialSchema for $name {
      fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::schema::ObjectBuilder::new()
          .schema_type(utoipa::openapi::schema::SchemaType::Type(
            utoipa::openapi::schema::Type::String,
          ))
          .pattern(Some("^[A-Za-z0-9_-]{1,64}$"))
          .into()
      }
    }

    impl utoipa::ToSchema for $name {}
  };
}

busy_key!(BusySourceKey);
busy_key!(BusyRecordKey);

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn a_record_has_a_stable_wire_form() {
    let record = BusyRecord {
      id: BusyRecordKey::parse("r1").unwrap(),
      kind: BusyKind::OutOfOffice,
      start: "2026-12-07T09:00:00".into(),
      zone: "Europe/Berlin".into(),
      duration_secs: 3600,
      maybe_rule: Some("FREQ=WEEKLY;BYDAY=MO".into()),
      excluded: vec!["2026-12-14T09:00:00".into()],
      extra: Vec::new(),
    };
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(
      value,
      json!({
        "id": "r1",
        "kind": "out_of_office",
        "start": "2026-12-07T09:00:00",
        "zone": "Europe/Berlin",
        "duration_secs": 3600,
        "rule": "FREQ=WEEKLY;BYDAY=MO",
        "excluded": ["2026-12-14T09:00:00"],
      })
    );
    assert_eq!(serde_json::from_value::<BusyRecord>(value).unwrap(), record);
  }

  #[test]
  fn an_unknown_kind_is_kept() {
    let kind: BusyKind = serde_json::from_value(json!("elsewhere")).unwrap();
    assert_eq!(kind, BusyKind::Unknown("elsewhere".into()));
  }

  #[test]
  fn keys_are_checked() {
    assert!(BusySourceKey::parse("a-B_9").is_ok());
    assert!(BusySourceKey::parse("").is_err());
    assert!(BusySourceKey::parse(&"x".repeat(65)).is_err());
    assert!(BusyRecordKey::parse("a/b").is_err());
    assert!(serde_json::from_value::<BusySourceKey>(json!("bad key")).is_err());
  }
}
