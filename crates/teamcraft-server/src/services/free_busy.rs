//! Free/busy (docs/calendar.md §6.3): the busy records a user's apps publish, "Find a time" for
//! members, and the busy part of "in a meeting". Records are expanded with the calendar's own engine
//! (`teamcraft_client_api::calendar::busy`); the server never polls a remote calendar.
//!
//! The signed policy `calendar_free_busy` decides: with it off the server keeps no records (they go
//! when the policy is appended), refuses new ones, and answers from meetings alone.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use teamcraft_client_api::calendar::busy::{self, BusyPeriodOf};
use teamcraft_client_api::calendar::expand::ExpansionLimits;
use teamcraft_db::{BusyRecordLimits, NewBusyRecord, ReplaceBusyOutcome, StoredBusyRecord};
use teamcraft_proto::{
  BusyKind, BusyPeriod, BusyRecord, BusySource, BusySourceKey, CalendarFreeBusyPolicy, FreeBusyQuery,
  FreeBusyResponse, ListBusyRecordsResponse, PutBusyRecordsRequest, UnixMillis, UserFreeBusy, UserId,
};
use time::OffsetDateTime;
use tracing::{info, warn};

use super::access::is_guest;
use super::convert::{offset_date_time, unix_millis};
use crate::auth::AuthenticatedUser;
use crate::error::ApiError;
use crate::state::AppState;

/// Instances one record's expansion looks at per question: a minutely rule can't keep the server busy.
const MAX_INSTANCES_PER_RECORD: usize = 2_000;
/// Work steps of one record's expansion per question.
const MAX_STEPS_PER_RECORD: u64 = 50_000;
/// Range of the question presence asks: what is going on right now.
const PRESENCE_PROBE_MS: i64 = 1_000;

/// `PUT /me/busy-records/{source}`: replaces one source's records of the caller.
pub async fn put_busy_records(
  state: &AppState,
  caller: &AuthenticatedUser,
  source: &BusySourceKey,
  request: &PutBusyRecordsRequest,
) -> Result<(), ApiError> {
  if !is_published(state) {
    return Err(ApiError::Forbidden(
      "the workspace policy doesn't publish free/busy".into(),
    ));
  }
  let limits = &state.settings.get().limits;
  let max_dates = limits.max_busy_record_dates;
  let mut seen = HashSet::new();
  let mut rows = Vec::with_capacity(request.records.len());
  for record in &request.records {
    if !seen.insert(record.id.as_str()) {
      return Err(ApiError::InvalidRequest(format!(
        "busy record {} appears twice",
        record.id
      )));
    }
    let window = busy::check(record, max_dates)
      .map_err(|error| ApiError::InvalidRequest(format!("busy record {}: {error}", record.id)))?;
    let body =
      serde_json::to_string(record).map_err(|error| ApiError::Internal(format!("busy record: {error}")))?;
    rows.push(NewBusyRecord {
      record: record.id.as_str(),
      body,
      starts_at: offset_time(window.starts_at),
      maybe_ends_at: window.maybe_ends_at.map(offset_time),
    });
  }
  let outcome = state
    .database
    .replace_busy_records(
      caller.user.id,
      source,
      &rows,
      BusyRecordLimits {
        max_sources: limits.max_busy_sources_per_user,
        max_records: limits.max_busy_records_per_user,
      },
    )
    .await?;
  match outcome {
    ReplaceBusyOutcome::Replaced => {},
    ReplaceBusyOutcome::TooManySources => {
      return Err(ApiError::PayloadTooLarge(format!(
        "at most {} free/busy sources per user",
        limits.max_busy_sources_per_user
      )));
    },
    ReplaceBusyOutcome::TooManyRecords => {
      return Err(ApiError::PayloadTooLarge(format!(
        "at most {} busy records per user",
        limits.max_busy_records_per_user
      )));
    },
  }
  // "In a meeting" follows at once, not with the next periodic refresh.
  super::presence::refresh_presence(state, caller.user.id).await
}

/// `GET /me/busy-records`: what the caller's devices published.
pub async fn list_busy_records(
  state: &AppState,
  caller: &AuthenticatedUser,
) -> Result<ListBusyRecordsResponse, ApiError> {
  let mut sources: Vec<BusySource> = Vec::new();
  for stored in state.database.list_busy_records(caller.user.id).await? {
    let Some((source, record)) = parsed(&stored) else {
      continue;
    };
    match sources.last_mut() {
      Some(last) if last.source == source => last.records.push(record),
      _ => sources.push(BusySource {
        source,
        records: vec![record],
      }),
    }
  }
  Ok(ListBusyRecordsResponse { sources })
}

/// `GET /free-busy`: when the asked-for users are busy in the range. Members only; guests are
/// refused (they don't schedule meetings and shouldn't learn the members' days).
pub async fn free_busy(
  state: &AppState,
  caller: &AuthenticatedUser,
  query: &FreeBusyQuery,
) -> Result<FreeBusyResponse, ApiError> {
  if is_guest(caller) {
    return Err(ApiError::Forbidden("guests can't look up free/busy".into()));
  }
  let limits = &state.settings.get().limits;
  let users = parse_users(&query.users, limits.max_free_busy_users)?;
  let max_range_ms = i64::from(limits.max_free_busy_range_days.max(1)) * 86_400_000;
  if query.to <= query.from {
    return Err(ApiError::InvalidRequest("`to` must be after `from`".into()));
  }
  if query.to.saturating_sub(query.from) > max_range_ms {
    return Err(ApiError::InvalidRequest(format!(
      "the range covers at most {} days",
      limits.max_free_busy_range_days
    )));
  }
  let (from, to) = (time_of(query.from)?, time_of(query.to)?);
  let mut found: HashMap<UserId, UserFreeBusy> = HashMap::new();
  for (user, periods, is_truncated) in record_periods(state, &users, from, to).await? {
    let entry = found.entry(user).or_insert_with(|| empty(user));
    entry.is_truncated |= is_truncated;
    entry.periods.extend(periods.into_iter().map(period_of));
  }
  for (user, starts_at, ends_at) in meeting_periods(state, &users, from, to).await? {
    found
      .entry(user)
      .or_insert_with(|| empty(user))
      .periods
      .push(BusyPeriod {
        starts_at,
        ends_at,
        kind: BusyKind::Busy,
      });
  }
  let answer = users
    .iter()
    .map(|user| {
      let mut entry = found.remove(user).unwrap_or_else(|| empty(*user));
      entry.periods = merged(entry.periods);
      entry
    })
    .collect();
  Ok(FreeBusyResponse { users: answer })
}

/// Users among `users` whose published busy records say they are busy (or out of office) at `now`,
/// with the latest end of those periods. Tentative times don't count. Nothing while the policy is
/// off.
pub async fn users_busy_at(
  state: &AppState,
  users: &[UserId],
  now: OffsetDateTime,
) -> Result<HashMap<UserId, OffsetDateTime>, ApiError> {
  let probe_end = now + time::Duration::milliseconds(PRESENCE_PROBE_MS);
  let mut busy: HashMap<UserId, OffsetDateTime> = HashMap::new();
  let now_at = to_timestamp(now)?;
  for (user, periods, _) in record_periods(state, users, now, probe_end).await? {
    for period in periods {
      let counts = matches!(period.kind, BusyKind::Busy | BusyKind::OutOfOffice)
        && period.starts_at <= now_at
        && period.ends_at > now_at;
      if counts {
        let end = offset_time(period.ends_at);
        busy
          .entry(user)
          .and_modify(|latest| *latest = (*latest).max(end))
          .or_insert(end);
      }
    }
  }
  Ok(busy)
}

/// The signed policy turned free/busy off: every record goes at once.
pub async fn forget_all(state: &AppState) -> Result<(), ApiError> {
  let removed = state.database.delete_all_busy_records().await?;
  info!(removed, "free/busy is off: busy records removed");
  Ok(())
}

/// Whether the workspace policy publishes free/busy. A value this server doesn't know counts as off.
pub fn is_published(state: &AppState) -> bool {
  state.policy.get().calendar_free_busy == CalendarFreeBusyPolicy::Published
}

/// The expanded periods of the users' records in `from..to`, per record.
async fn record_periods(
  state: &AppState,
  users: &[UserId],
  from: OffsetDateTime,
  to: OffsetDateTime,
) -> Result<Vec<(UserId, Vec<BusyPeriodOf>, bool)>, ApiError> {
  if !is_published(state) || users.is_empty() {
    return Ok(Vec::new());
  }
  let (from_at, to_at) = (to_timestamp(from)?, to_timestamp(to)?);
  let max_dates = state.settings.get().limits.max_busy_record_dates;
  let limits = ExpansionLimits {
    max_instances: MAX_INSTANCES_PER_RECORD,
    max_steps: MAX_STEPS_PER_RECORD,
  };
  let stored = state.database.busy_records_between(users, from, to).await?;
  let mut found = Vec::with_capacity(stored.len());
  for row in &stored {
    let Some((_, record)) = parsed(row) else {
      continue;
    };
    match busy::periods_between(&record, from_at, to_at, max_dates, &limits) {
      Ok(periods) => found.push((row.user, periods.periods, periods.is_truncated)),
      // Checked when it was stored; a lower limit since then leaves it out.
      Err(error) => warn!(%error, user_id = %row.user, "a stored busy record no longer expands"),
    }
  }
  Ok(found)
}

/// The occurrences of the users' meetings in `from..to`: single meetings and the occurrences of
/// series that aren't cancelled or skipped.
async fn meeting_periods(
  state: &AppState,
  users: &[UserId],
  from: OffsetDateTime,
  to: OffsetDateTime,
) -> Result<Vec<(UserId, UnixMillis, UnixMillis)>, ApiError> {
  let meetings = state.database.busy_meetings_between(users, from, to).await?;
  let (from_ms, to_ms) = (unix_millis(from).0, unix_millis(to).0);
  let mut series_starts: HashMap<teamcraft_proto::MeetingId, Vec<i64>> = HashMap::new();
  let mut found = Vec::new();
  for meeting in meetings {
    let (first_ms, last_ms) = (unix_millis(meeting.starts_at).0, unix_millis(meeting.ends_at).0);
    let duration_ms = last_ms.saturating_sub(first_ms);
    if !meeting.is_series {
      found.push((meeting.user, UnixMillis(first_ms), UnixMillis(last_ms)));
      continue;
    }
    if let Entry::Vacant(slot) = series_starts.entry(meeting.meeting) {
      let starts = match state.database.get_meeting(meeting.meeting).await? {
        // Occurrences that started before `from` may still run into it.
        Some(stored) => {
          super::meetings::occurrence_starts(state, &stored, from_ms.saturating_sub(duration_ms), to_ms)
            .await?
        },
        None => Vec::new(),
      };
      slot.insert(starts);
    }
    for start in series_starts.get(&meeting.meeting).into_iter().flatten() {
      let end = start.saturating_add(duration_ms);
      if end > from_ms {
        found.push((meeting.user, UnixMillis(*start), UnixMillis(end)));
      }
    }
  }
  Ok(found)
}

/// Sorts the periods and merges overlapping or touching ones of the same kind.
fn merged(mut periods: Vec<BusyPeriod>) -> Vec<BusyPeriod> {
  periods.sort_by_key(|period| (period.starts_at.0, period.ends_at.0));
  let mut out: Vec<BusyPeriod> = Vec::with_capacity(periods.len());
  for period in periods {
    let maybe_same = out
      .iter_mut()
      .rev()
      .find(|kept| kept.kind == period.kind && kept.ends_at.0 >= period.starts_at.0);
    match maybe_same {
      Some(kept) => kept.ends_at = UnixMillis(kept.ends_at.0.max(period.ends_at.0)),
      None => out.push(period),
    }
  }
  out
}

fn parsed(stored: &StoredBusyRecord) -> Option<(BusySourceKey, BusyRecord)> {
  let source = BusySourceKey::parse(&stored.source).ok()?;
  match serde_json::from_str(&stored.body) {
    Ok(record) => Some((source, record)),
    Err(error) => {
      warn!(%error, user_id = %stored.user, "a stored busy record doesn't read");
      None
    },
  }
}

fn parse_users(text: &str, max_users: u32) -> Result<Vec<UserId>, ApiError> {
  let mut users = Vec::new();
  for part in text.split(',').map(str::trim).filter(|part| !part.is_empty()) {
    let user: UserId = part
      .parse()
      .map_err(|_| ApiError::InvalidRequest(format!("invalid user ID {part:?}")))?;
    if !users.contains(&user) {
      users.push(user);
    }
  }
  if users.is_empty() {
    return Err(ApiError::InvalidRequest("name at least one user".into()));
  }
  if users.len() > usize::try_from(max_users.max(1)).unwrap_or(usize::MAX) {
    return Err(ApiError::InvalidRequest(format!(
      "at most {max_users} users per request"
    )));
  }
  Ok(users)
}

fn period_of(period: BusyPeriodOf) -> BusyPeriod {
  BusyPeriod {
    starts_at: UnixMillis(period.starts_at.as_millisecond()),
    ends_at: UnixMillis(period.ends_at.as_millisecond()),
    kind: period.kind,
  }
}

fn empty(user: UserId) -> UserFreeBusy {
  UserFreeBusy {
    user_id: user,
    periods: Vec::new(),
    is_truncated: false,
  }
}

fn time_of(millis: i64) -> Result<OffsetDateTime, ApiError> {
  offset_date_time(UnixMillis(millis)).ok_or_else(|| ApiError::InvalidRequest("time is out of range".into()))
}

fn to_timestamp(time: OffsetDateTime) -> Result<Timestamp, ApiError> {
  Timestamp::from_millisecond(unix_millis(time).0)
    .map_err(|_| ApiError::InvalidRequest("time is out of range".into()))
}

fn offset_time(at: Timestamp) -> OffsetDateTime {
  offset_date_time(UnixMillis(at.as_millisecond())).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn overlapping_periods_of_one_kind_merge() {
    let periods = merged(vec![
      period(10, 20, BusyKind::Busy),
      period(0, 5, BusyKind::Busy),
      period(15, 30, BusyKind::Busy),
      period(12, 14, BusyKind::Tentative),
      period(30, 40, BusyKind::Busy),
    ]);
    assert_eq!(
      periods,
      vec![
        period(0, 5, BusyKind::Busy),
        period(10, 40, BusyKind::Busy),
        period(12, 14, BusyKind::Tentative),
      ]
    );
  }

  #[test]
  fn users_are_parsed_once_and_capped() {
    assert_eq!(parse_users("1, 2,1", 5).unwrap().len(), 2);
    assert!(parse_users("", 5).is_err());
    assert!(parse_users("1,x", 5).is_err());
    assert!(parse_users("1,2,3", 2).is_err());
  }

  fn period(start: i64, end: i64, kind: BusyKind) -> BusyPeriod {
    BusyPeriod {
      starts_at: UnixMillis(start),
      ends_at: UnixMillis(end),
      kind,
    }
  }
}
