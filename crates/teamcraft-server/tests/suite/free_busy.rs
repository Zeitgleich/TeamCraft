//! Free/busy against a real server and Postgres (docs/calendar.md §6.3, issue #2553): published busy
//! records, their expansion across a daylight-saving change, "Find a time" for members only, the
//! range and user caps, the signed policy turning it off, deactivation, and "in a meeting" from busy
//! records.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use common::*;
use jiff::{SignedDuration, Timestamp};
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_proto::{PolicyDocument, WorkspacePolicy};
use teamcraft_server::testing::{TestApp, TestUser};

macro_rules! app {
  () => {
    match TestApp::start().await {
      Some(app) => app,
      None => return,
    }
  };
}

/// 2026-10-01T00:00:00Z and 2026-11-30T00:00:00Z: around the autumn change in Berlin (25 October).
const AUTUMN_FROM_MS: i64 = 1_790_812_800_000;
const AUTUMN_TO_MS: i64 = 1_795_996_800_000;

mod records {
  use super::*;

  #[tokio::test]
  async fn a_weekly_series_keeps_its_wall_clock_across_the_autumn_change() {
    let app = app!();
    let (alice, carol) = (owner(), member("carol"));
    let alice_id = user_id(&app, &alice).await;
    let series = record(
      "r0",
      "2026-10-12T09:00:00",
      "Europe/Berlin",
      3600,
      Some("FREQ=WEEKLY;COUNT=4"),
    );
    put(&app, &alice, "work", json!([series])).await;

    let answer = free_busy(&app, &carol, &alice_id, AUTUMN_FROM_MS, AUTUMN_TO_MS).await;
    let starts: Vec<i64> = periods(&answer, 0)
      .iter()
      .map(|period| period["starts_at"].as_i64().unwrap())
      .collect();
    // 09:00 in Berlin: 07:00Z in summer time, 08:00Z after the change.
    assert_eq!(
      starts,
      [
        ms("2026-10-12T07:00:00Z"),
        ms("2026-10-19T07:00:00Z"),
        ms("2026-10-26T08:00:00Z"),
        ms("2026-11-02T08:00:00Z"),
      ]
    );
    assert!(periods(&answer, 0).iter().all(|period| period["kind"] == "busy"
      && period["ends_at"].as_i64().unwrap() - period["starts_at"].as_i64().unwrap() == 3_600_000));
    // No title, no calendar: the server holds only what was published.
    let mine = app.get(&alice, "/me/busy-records").await;
    assert_eq!(mine.status, StatusCode::OK, "{}", mine.body);
    assert_eq!(mine.body["sources"][0]["source"], "work");
    assert_eq!(mine.body["sources"][0]["records"][0], series);
  }

  #[tokio::test]
  async fn a_source_is_replaced_whole_and_an_empty_set_removes_it() {
    let app = app!();
    let alice = owner();
    put(
      &app,
      &alice,
      "work",
      json!([
        record("r0", "2026-12-07T09:00:00", "UTC", 600, None),
        record("r1", "2026-12-08T09:00:00", "UTC", 600, None)
      ]),
    )
    .await;
    put(
      &app,
      &alice,
      "home",
      json!([record("r0", "2026-12-09T09:00:00", "UTC", 600, None)]),
    )
    .await;
    put(
      &app,
      &alice,
      "work",
      json!([record("r0", "2026-12-10T09:00:00", "UTC", 600, None)]),
    )
    .await;
    let mine = app.get(&alice, "/me/busy-records").await;
    let sources = mine.body["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    let work = sources.iter().find(|source| source["source"] == "work").unwrap();
    assert_eq!(work["records"].as_array().unwrap().len(), 1);
    assert_eq!(work["records"][0]["start"], "2026-12-10T09:00:00");

    put(&app, &alice, "work", json!([])).await;
    let mine = app.get(&alice, "/me/busy-records").await;
    assert_eq!(mine.body["sources"].as_array().unwrap().len(), 1);
    assert_eq!(mine.body["sources"][0]["source"], "home");
  }

  #[tokio::test]
  async fn bad_records_are_refused() {
    let app = app!();
    let alice = owner();
    for records in [
      json!([record("r0", "2026-12-07T09:00:00", "Mars/Olympus", 600, None)]),
      json!([record("r0", "next week", "UTC", 600, None)]),
      json!([record(
        "r0",
        "2026-12-07T09:00:00",
        "UTC",
        600,
        Some("FREQ=SOMETIMES")
      )]),
      json!([
        record("r0", "2026-12-07T09:00:00", "UTC", 600, None),
        record("r0", "2026-12-08T09:00:00", "UTC", 600, None)
      ]),
    ] {
      let reply = app
        .put(&alice, "/me/busy-records/work", json!({ "records": records }))
        .await;
      assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    }
    let reply = app
      .put(&alice, "/me/busy-records/not%20a%20key", json!({ "records": [] }))
      .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
  }

  #[tokio::test]
  async fn records_are_limited_per_user() {
    let app = app!();
    let alice = owner();
    let max_sources = app.state.settings.get().limits.max_busy_sources_per_user;
    for index in 0..max_sources {
      put(
        &app,
        &alice,
        &format!("s{index}"),
        json!([record("r0", "2026-12-07T09:00:00", "UTC", 600, None)]),
      )
      .await;
    }
    let refused = app
      .put(
        &alice,
        "/me/busy-records/one-more",
        json!({ "records": [record("r0", "2026-12-07T09:00:00", "UTC", 600, None)] }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", refused.body);
  }

  #[tokio::test]
  async fn deactivation_removes_the_records_at_once() {
    let app = app!();
    let carol = member("carol");
    let carol_id = user_id(&app, &carol).await;
    put(
      &app,
      &carol,
      "work",
      json!([record("r0", "2026-12-07T09:00:00", "UTC", 600, None)]),
    )
    .await;
    assert_eq!(count_records(&app, &carol_id).await, 1);
    sqlx_exec(
      &app,
      &format!("UPDATE users SET deactivated_at = now() WHERE id = {carol_id}"),
    )
    .await;
    assert_eq!(count_records(&app, &carol_id).await, 0);
  }
}

mod lookup {
  use super::*;

  #[tokio::test]
  async fn guests_are_refused() {
    let app = app!();
    let (alice, gina) = (owner(), guest("gina"));
    let alice_id = user_id(&app, &alice).await;
    let reply = app
      .get(
        &gina,
        &format!(
          "/free-busy?users={alice_id}&from={AUTUMN_FROM_MS}&to={}",
          AUTUMN_FROM_MS + 3_600_000
        ),
      )
      .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
  }

  #[tokio::test]
  async fn the_range_and_the_number_of_people_are_capped() {
    let app = app!();
    let carol = member("carol");
    let alice_id = user_id(&app, &owner()).await;
    let max_days = i64::from(app.state.settings.get().limits.max_free_busy_range_days);
    let day_ms = 86_400_000;
    let too_long = format!(
      "/free-busy?users={alice_id}&from=0&to={}",
      (max_days + 1) * day_ms
    );
    assert_eq!(app.get(&carol, &too_long).await.status, StatusCode::BAD_REQUEST);
    let backwards = format!("/free-busy?users={alice_id}&from={day_ms}&to=0");
    assert_eq!(app.get(&carol, &backwards).await.status, StatusCode::BAD_REQUEST);
    let max_users = app.state.settings.get().limits.max_free_busy_users;
    let many: Vec<String> = (1..=u64::from(max_users) + 1).map(|id| id.to_string()).collect();
    let crowded = format!("/free-busy?users={}&from=0&to={day_ms}", many.join(","));
    assert_eq!(app.get(&carol, &crowded).await.status, StatusCode::BAD_REQUEST);
    let fine = format!("/free-busy?users={alice_id}&from=0&to={}", max_days * day_ms);
    let reply = app.get(&carol, &fine).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["users"][0]["user_id"], alice_id);
    assert_eq!(reply.body["users"][0]["periods"], json!([]));
  }

  #[tokio::test]
  async fn with_the_policy_off_records_go_new_ones_are_refused_and_nothing_is_answered() {
    let app = app!();
    let (alice, carol) = (owner(), member("carol"));
    let alice_id = user_id(&app, &alice).await;
    put(
      &app,
      &alice,
      "work",
      json!([record("r0", "2026-10-12T09:00:00", "UTC", 600, None)]),
    )
    .await;
    assert_eq!(count_records(&app, &alice_id).await, 1);

    publish_policy(&app, 1, |policy| policy["calendar_free_busy"] = json!("off")).await;
    assert_eq!(count_records(&app, &alice_id).await, 0);
    let refused = app
      .put(
        &alice,
        "/me/busy-records/work",
        json!({ "records": [record("r0", "2026-10-12T09:00:00", "UTC", 600, None)] }),
      )
      .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    let answer = free_busy(&app, &carol, &alice_id, AUTUMN_FROM_MS, AUTUMN_TO_MS).await;
    assert_eq!(answer["users"][0]["periods"], json!([]));

    publish_policy(&app, 2, |policy| {
      policy["calendar_free_busy"] = json!("published")
    })
    .await;
    put(
      &app,
      &alice,
      "work",
      json!([record("r0", "2026-10-12T09:00:00", "UTC", 600, None)]),
    )
    .await;
    let answer = free_busy(&app, &carol, &alice_id, AUTUMN_FROM_MS, AUTUMN_TO_MS).await;
    assert_eq!(periods(&answer, 0).len(), 1);
  }
}

mod presence {
  use super::*;

  #[tokio::test]
  async fn a_busy_record_going_on_now_shows_in_a_meeting_and_a_tentative_one_doesnt() {
    let app = app!();
    let (alice, carol) = (owner(), member("carol"));
    let alice_id = user_id(&app, &alice).await;
    let device = register_device(&app, &alice).await;
    let _socket = ws::connect(&app, &alice, &device).await;

    let started = Timestamp::now()
      .checked_sub(SignedDuration::from_mins(10))
      .unwrap();
    let start = jiff::tz::TimeZone::UTC
      .to_datetime(started)
      .strftime("%Y-%m-%dT%H:%M:%S")
      .to_string();
    let mut tentative = record("r0", &start, "UTC", 3600, None);
    tentative["kind"] = json!("tentative");
    put(&app, &alice, "work", json!([tentative])).await;
    assert!(presence_of(&app, &carol, &alice_id).await.get("status").is_none());

    put(
      &app,
      &alice,
      "work",
      json!([record("r0", &start, "UTC", 3600, None)]),
    )
    .await;
    let shown = presence_of(&app, &carol, &alice_id).await;
    assert_eq!(shown["status"]["activity"], "in_meeting", "{shown}");
    let ends_at = shown["status"]["expires_at"].as_i64().unwrap();
    let expected = started
      .checked_add(SignedDuration::from_hours(1))
      .unwrap()
      .as_millisecond();
    // The record's start was written to the second.
    assert!((ends_at - expected).abs() < 1_000, "{ends_at} vs {expected}");

    put(&app, &alice, "work", json!([])).await;
    assert!(presence_of(&app, &carol, &alice_id).await.get("status").is_none());
  }
}

fn record(id: &str, start: &str, zone: &str, duration_secs: u32, maybe_rule: Option<&str>) -> Value {
  let mut record = json!({
    "id": id,
    "kind": "busy",
    "start": start,
    "zone": zone,
    "duration_secs": duration_secs,
  });
  if let Some(rule) = maybe_rule {
    record["rule"] = json!(rule);
  }
  record
}

async fn put(app: &TestApp, user: &TestUser, source: &str, records: Value) {
  let reply = app
    .put(
      user,
      &format!("/me/busy-records/{source}"),
      json!({ "records": records }),
    )
    .await;
  assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
}

async fn free_busy(app: &TestApp, viewer: &TestUser, users: &str, from: i64, to: i64) -> Value {
  let reply = app
    .get(viewer, &format!("/free-busy?users={users}&from={from}&to={to}"))
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body
}

fn periods(answer: &Value, index: usize) -> Vec<Value> {
  answer["users"][index]["periods"]
    .as_array()
    .cloned()
    .unwrap_or_default()
}

fn ms(at: &str) -> i64 {
  at.parse::<Timestamp>().unwrap().as_millisecond()
}

async fn presence_of(app: &TestApp, viewer: &TestUser, user: &str) -> Value {
  let reply = app.get(viewer, &format!("/presence?user_ids={user}")).await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["presences"][0].clone()
}

async fn publish_policy(app: &TestApp, version: u64, edit: impl FnOnce(&mut Value)) {
  use base64::Engine;
  let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
  let alice = owner();
  let devices = app.get(&alice, "/devices").await;
  let device = match devices.body["devices"].as_array().and_then(|list| list.first()) {
    Some(device) => device["id"].as_str().unwrap().to_owned(),
    None => register_device(app, &alice).await,
  };
  let mut value = serde_json::to_value(PolicyDocument {
    version,
    policy: WorkspacePolicy::default(),
  })
  .unwrap();
  edit(&mut value["policy"]);
  let reply = app
    .post(
      &alice,
      "/workspace/policy",
      json!({
        "expected_version": version - 1,
        "payload": b64(&serde_json::to_vec(&value).unwrap()),
        "signature": b64(b"sig"),
        "signer_device_id": device,
      }),
    )
    .await;
  assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
}

async fn count_records(app: &TestApp, user: &str) -> i64 {
  teamcraft_db::testing::sqlx::query_scalar(teamcraft_db::testing::sqlx::AssertSqlSafe(format!(
    "SELECT count(*) FROM busy_records WHERE user_id = {user}"
  )))
  .fetch_one(app.sql_pool())
  .await
  .unwrap()
}

async fn sqlx_exec(app: &TestApp, statement: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .execute(app.sql_pool())
    .await
    .unwrap();
}
