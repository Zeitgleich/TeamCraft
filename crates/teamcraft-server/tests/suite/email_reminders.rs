//! E-mail reminders of calendar entries against a real server and Postgres (docs/calendar.md §8.2):
//! availability, the replace-set (idempotent, sent ones never again, an empty set cancels), the
//! checks, the per-user limit, the signed policy turning them off, deleting the entry or the
//! calendar, and the send job with a fake mail server and an injected clock (retries, given up
//! after the occurrence).
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use crate::common;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_proto::{EmailReminderAvailability, PolicyDocument, UserId, WorkspacePolicy};
use teamcraft_server::services::email_reminders;
use teamcraft_server::testing::{FakeMailer, Reply, TestApp, TestUser};
use time::OffsetDateTime;

const EVENT_A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const EVENT_B: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;

macro_rules! app_with_mail {
  ($mailer:expr) => {
    match TestApp::start_with_mailer(|_| {}, $mailer.clone()).await {
      Some(app) => app,
      None => return,
    }
  };
}

mod availability {
  use super::*;

  #[tokio::test]
  async fn without_a_mail_server_registering_is_refused_and_cancelling_works() {
    let Some(app) = TestApp::start().await else {
      return;
    };
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    assert_eq!(availability(&app, &alice).await, "no_mail_server");
    let refused = put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    assert_eq!(
      refused.status,
      StatusCode::SERVICE_UNAVAILABLE,
      "{}",
      refused.body
    );
    assert_eq!(refused.error_code(), "email_reminders_unavailable");
    let cancelled = put(&app, &alice, &calendar, EVENT_A, json!([])).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    assert_eq!(cancelled.body["pending"], 0);
    app.stop().await;
  }

  #[tokio::test]
  async fn an_account_without_an_address_is_told_so() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let alice_id = user_id(&app, &alice).await;
    assert_eq!(availability(&app, &alice).await, "available");
    // A request would take the address from the token again; the service is asked directly.
    sqlx_exec(
      &app,
      &format!("UPDATE users SET email = NULL WHERE id = {alice_id}"),
    )
    .await;
    let user: UserId = alice_id.parse().unwrap();
    assert_eq!(
      email_reminders::availability(&app.state, user).await.unwrap(),
      EmailReminderAvailability::NoAddress
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn with_the_policy_off_waiting_reminders_go_and_new_ones_are_refused() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    let stored = put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
    assert_eq!(count_rows(&app).await, 1);

    publish_policy(&app, 1, |policy| {
      policy["calendar_email_reminders"] = json!("off")
    })
    .await;
    assert_eq!(availability(&app, &alice).await, "policy_off");
    assert_eq!(count_rows(&app).await, 0);
    let refused = put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    assert_eq!(refused.error_code(), "email_reminders_off");
    let cancelled = put(&app, &alice, &calendar, EVENT_A, json!([])).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);

    publish_policy(&app, 2, |policy| {
      policy["calendar_email_reminders"] = json!("allowed")
    })
    .await;
    assert_eq!(availability(&app, &alice).await, "available");
    app.stop().await;
  }

  #[tokio::test]
  async fn a_policy_with_too_many_reminders_per_entry_is_refused() {
    let Some(app) = TestApp::start().await else {
      return;
    };
    let reply = post_policy(&app, 1, |policy| policy["calendar_max_reminders"] = json!(21)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    app.stop().await;
  }
}

mod registration {
  use super::*;

  #[tokio::test]
  async fn the_same_set_twice_is_the_same_rows_and_a_sent_one_is_not_sent_again() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    let set = json!([registration("a", HOUR_MS), registration("b", 2 * HOUR_MS)]);
    for _ in 0..2 {
      let stored = put(&app, &alice, &calendar, EVENT_A, set.clone()).await;
      assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
      assert_eq!(stored.body["pending"], 2);
    }
    assert_eq!(
      states(&app).await,
      [
        ("a".into(), "pending".into(), 0),
        ("b".into(), "pending".into(), 0)
      ]
    );

    // An hour and a half later: "a" is due, "b" isn't.
    let sent = email_reminders::run_due(&app.state, at(90 * MINUTE_MS))
      .await
      .unwrap();
    assert_eq!(sent, 1);
    let mails = mailer.sent();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to_address, "alice@example.com");
    assert!(
      mails[0].subject.starts_with("Reminder: Planning at "),
      "{}",
      mails[0].subject
    );
    assert!(mails[0].text.contains("Where: Room 4"), "{}", mails[0].text);
    assert!(
      mails[0]
        .maybe_html
        .as_deref()
        .is_some_and(|html| html.contains("Room 4"))
    );

    // The device writes the set again (a retry, another device): nothing is mailed twice.
    let again = put(&app, &alice, &calendar, EVENT_A, set.clone()).await;
    assert_eq!(again.body["pending"], 1, "{}", again.body);
    assert_eq!(
      email_reminders::run_due(&app.state, at(90 * MINUTE_MS))
        .await
        .unwrap(),
      0
    );
    assert_eq!(mailer.sent().len(), 1);

    // Cancelling removes what waits; the sent one stays as it was.
    let cancelled = put(&app, &alice, &calendar, EVENT_A, json!([])).await;
    assert_eq!(cancelled.body["pending"], 0, "{}", cancelled.body);
    assert_eq!(states(&app).await, [("a".into(), "sent".into(), 1)]);
    app.stop().await;
  }

  #[tokio::test]
  async fn a_changed_time_waits_again_and_a_left_out_one_goes() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS), registration("b", 2 * HOUR_MS)]),
    )
    .await;
    let moved = put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", 3 * HOUR_MS)]),
    )
    .await;
    assert_eq!(moved.body["pending"], 1, "{}", moved.body);
    assert_eq!(states(&app).await, [("a".into(), "pending".into(), 0)]);
    assert_eq!(
      email_reminders::run_due(&app.state, at(90 * MINUTE_MS))
        .await
        .unwrap(),
      0
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn bad_sets_and_other_peoples_calendars_are_refused() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let (alice, carol) = (owner(), member("carol"));
    let calendar = default_calendar(&app, &alice).await;
    user_id(&app, &carol).await;

    // The default policy allows 5 reminders per entry on 10 occurrences.
    let too_many: Vec<Value> = (0..51)
      .map(|index| registration(&format!("k{index}"), HOUR_MS))
      .collect();
    let mut bad_zone = registration("a", HOUR_MS);
    bad_zone["content"]["time_zone"] = json!("Mars/Olympus");
    let mut bad_link = registration("a", HOUR_MS);
    bad_link["content"]["join_url"] = json!("javascript:alert(1)");
    for set in [
      json!(too_many),
      json!([bad_zone]),
      json!([bad_link]),
      json!([registration("a", HOUR_MS), registration("a", 2 * HOUR_MS)]),
      json!([registration("a b", HOUR_MS)]),
    ] {
      let refused = put(&app, &alice, &calendar, EVENT_A, set).await;
      assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    }
    let foreign = put(
      &app,
      &carol,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.error_code(), "calendar_not_found");
    assert_eq!(count_rows(&app).await, 0);
    app.stop().await;
  }

  #[tokio::test]
  async fn more_waiting_reminders_than_the_limit_are_refused_whole() {
    let mailer = Arc::new(FakeMailer::default());
    let Some(app) = TestApp::start_with_mailer(
      |settings| settings.limits.max_email_reminders_per_user = 3,
      mailer.clone(),
    )
    .await
    else {
      return;
    };
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    let two = json!([registration("a", HOUR_MS), registration("b", HOUR_MS)]);
    assert_eq!(
      put(&app, &alice, &calendar, EVENT_A, two.clone()).await.status,
      StatusCode::OK
    );
    let refused = put(&app, &alice, &calendar, EVENT_B, two).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.error_code(), "email_reminder_limit");
    assert_eq!(count_rows(&app).await, 2);
    app.stop().await;
  }
}

mod deletion {
  use super::*;

  #[tokio::test]
  async fn deleting_the_entry_or_the_calendar_takes_the_reminders_along() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    default_calendar(&app, &alice).await;
    let calendar = calendar_of(&app, &alice, false).await;
    let device = register_device(&app, &alice).await;
    let object = format!("/calendars/{calendar}/objects/{EVENT_A}");
    let written = app.put(&alice, &object, sealed_put(&device)).await;
    assert_eq!(written.status, StatusCode::OK, "{}", written.body);
    put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    put(
      &app,
      &alice,
      &calendar,
      EVENT_B,
      json!([registration("b", HOUR_MS)]),
    )
    .await;
    assert_eq!(count_rows(&app).await, 2);

    let deletion = json!({
      "device_id": device,
      "base_revision": written.body["object"]["revision"],
      "tombstone": {"content_key_id": "AQ==", "ciphertext": "ZGVs"},
    });
    let deleted = app.delete_json(&alice, &object, &deletion).await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(states(&app).await, [("b".into(), "pending".into(), 0)]);

    let gone = app.delete(&alice, &format!("/calendars/{calendar}")).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.body);
    assert_eq!(count_rows(&app).await, 0);
    app.stop().await;
  }
}

mod sending {
  use super::*;

  #[tokio::test]
  async fn a_refused_mail_is_tried_again_later_and_given_up_after_the_occurrence() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let calendar = default_calendar(&app, &alice).await;
    put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    mailer.refuse("alice@example.com");

    assert_eq!(
      email_reminders::run_due(&app.state, at(HOUR_MS)).await.unwrap(),
      0
    );
    assert_eq!(states(&app).await, [("a".into(), "pending".into(), 1)]);
    // Not again before the first retry delay (one minute).
    assert_eq!(
      email_reminders::run_due(&app.state, at(HOUR_MS + 30_000))
        .await
        .unwrap(),
      0
    );
    assert_eq!(states(&app).await, [("a".into(), "pending".into(), 1)]);
    assert_eq!(
      email_reminders::run_due(&app.state, at(HOUR_MS + 2 * MINUTE_MS))
        .await
        .unwrap(),
      0
    );
    assert_eq!(states(&app).await, [("a".into(), "pending".into(), 2)]);

    // Nothing was looked at until the entry was over: the reminder is given up, not tried.
    assert_eq!(
      email_reminders::run_due(&app.state, at(5 * HOUR_MS))
        .await
        .unwrap(),
      0
    );
    assert_eq!(states(&app).await, [("a".into(), "failed".into(), 3)]);
    assert!(mailer.sent().is_empty());
    app.stop().await;
  }

  #[tokio::test]
  async fn a_deactivated_account_gets_no_reminders() {
    let mailer = Arc::new(FakeMailer::default());
    let app = app_with_mail!(mailer);
    let alice = owner();
    let alice_id = user_id(&app, &alice).await;
    let calendar = default_calendar(&app, &alice).await;
    put(
      &app,
      &alice,
      &calendar,
      EVENT_A,
      json!([registration("a", HOUR_MS)]),
    )
    .await;
    sqlx_exec(
      &app,
      &format!("UPDATE users SET deactivated_at = now() WHERE id = {alice_id}"),
    )
    .await;
    assert_eq!(count_rows(&app).await, 0);
    assert_eq!(
      email_reminders::run_due(&app.state, at(2 * HOUR_MS))
        .await
        .unwrap(),
      0
    );
    assert!(mailer.sent().is_empty());
    app.stop().await;
  }
}

/// A registration firing `fire_in_ms` from now, for an entry starting an hour after that.
fn registration(key: &str, fire_in_ms: i64) -> Value {
  let fire_at = now_ms() + fire_in_ms;
  json!({
    "key": key,
    "fire_at": fire_at,
    "content": {
      "title": "Planning",
      "starts_at": fire_at + HOUR_MS,
      "ends_at": fire_at + 2 * HOUR_MS,
      "time_zone": "Europe/Berlin",
      "location": "Room 4",
      "calendar_name": "",
      "language": "en",
    },
  })
}

fn now_ms() -> i64 {
  i64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap()
}

/// `offset_ms` from now, for the send job.
fn at(offset_ms: i64) -> OffsetDateTime {
  OffsetDateTime::now_utc() + time::Duration::milliseconds(offset_ms)
}

async fn availability(app: &TestApp, user: &TestUser) -> String {
  let reply = app.get(user, "/calendars/email-reminders/availability").await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["availability"].as_str().unwrap().to_owned()
}

async fn put(app: &TestApp, user: &TestUser, calendar: &str, event: &str, reminders: Value) -> Reply {
  app
    .put(
      user,
      &format!("/calendars/{calendar}/events/{event}/email-reminders"),
      json!({ "reminders": reminders }),
    )
    .await
}

async fn default_calendar(app: &TestApp, user: &TestUser) -> String {
  calendar_of(app, user, true).await
}

async fn calendar_of(app: &TestApp, user: &TestUser, is_default: bool) -> String {
  let reply = app
    .post(
      user,
      "/me/calendars",
      json!({
        "protection": "encrypted",
        "details": {"form": "sealed", "content_key_id": "AQ==", "mls_epoch": 0, "ciphertext": "bmFtZQ=="},
        "is_default": is_default,
      }),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

fn sealed_put(device: &str) -> Value {
  json!({
    "device_id": device,
    "entry_kind": "event",
    "base_revision": 0,
    "payload": {"form": "sealed", "content_key_id": "AQ==", "ciphertext": "b25l"},
  })
}

async fn publish_policy(app: &TestApp, version: u64, edit: impl FnOnce(&mut Value)) {
  let reply = post_policy(app, version, edit).await;
  assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
}

async fn post_policy(app: &TestApp, version: u64, edit: impl FnOnce(&mut Value)) -> Reply {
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
  app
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
    .await
}

async fn count_rows(app: &TestApp) -> i64 {
  teamcraft_db::testing::sqlx::query_scalar("SELECT count(*) FROM calendar_email_reminders")
    .fetch_one(app.sql_pool())
    .await
    .unwrap()
}

/// Key, state and tries of every row, by key.
async fn states(app: &TestApp) -> Vec<(String, String, i32)> {
  teamcraft_db::testing::sqlx::query_as(
    "SELECT reminder_key, state, attempts FROM calendar_email_reminders ORDER BY reminder_key",
  )
  .fetch_all(app.sql_pool())
  .await
  .unwrap()
}

async fn sqlx_exec(app: &TestApp, statement: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .execute(app.sql_pool())
    .await
    .unwrap();
}
