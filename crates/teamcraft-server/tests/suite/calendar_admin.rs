//! Calendars in administration against a real server and Postgres (docs/calendar.md §9, issue
//! #2555): who sees a space's team calendars with their counts, a server admin's view and revocation
//! of somebody's CalDAV access, the audit entries, the meetings of people who left, and personal
//! calendars going with a deleted account.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use crate::common;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_server::config::{MailTexts, MeetingsConfig};
use teamcraft_server::testing::{FakeMailer, TestApp, TestUser};

const EVENT_A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
/// 2030-01-01 09:00 UTC and one hour later.
const STARTS_AT: i64 = 1_893_488_400_000;
const ENDS_AT: i64 = STARTS_AT + 3_600_000;

macro_rules! app {
  () => {
    match TestApp::start_with(|_| {}).await {
      Some(app) => app,
      None => return,
    }
  };
}

/// Owner alice made the space (its admin); carol is a member, gina a guest of it; eve is a member of
/// the instance outside the space; bob is a server admin outside it.
struct Scene {
  space: String,
  alice: TestUser,
  carol: TestUser,
  carol_id: String,
  gina: TestUser,
  eve: TestUser,
  bob: TestUser,
}

#[tokio::test]
async fn space_and_server_admins_list_team_calendars_with_counts_and_nobody_else() {
  let app = app!();
  let scene = scene(&app).await;
  let calendar = team_calendar(&app, &scene, "encrypted").await;
  let device = register_device(&app, &scene.carol).await;
  let written = app
    .put(
      &scene.carol,
      &format!("/calendars/{calendar}/objects/{EVENT_A}"),
      sealed_put(&device),
    )
    .await;
  assert_eq!(written.status, StatusCode::OK, "{}", written.body);

  let path = format!("/spaces/{}/team-calendars", scene.space);
  for user in [&scene.alice, &scene.bob] {
    let reply = app.get(user, &path).await;
    assert_eq!(reply.status, StatusCode::OK, "{}: {}", user.username, reply.body);
    let listed = &reply.body["calendars"][0];
    assert_eq!(listed["id"], calendar.as_str());
    assert_eq!(listed["name"], "Team");
    assert_eq!(
      listed["member_count"], 2,
      "alice and carol; the guest doesn't count"
    );
    assert_eq!(listed["object_count"], 1);
    assert_eq!(listed["protection"], "encrypted");
    assert!(listed["last_change_at"].as_i64().unwrap() >= listed["created_at"].as_i64().unwrap());
    assert!(
      listed.get("payload").is_none() && listed.get("objects").is_none(),
      "no contents"
    );
  }
  for (user, expected) in [
    (&scene.carol, StatusCode::FORBIDDEN),
    (&scene.gina, StatusCode::FORBIDDEN),
    // An invite-only space an outsider can't see.
    (&scene.eve, StatusCode::NOT_FOUND),
  ] {
    assert_eq!(app.get(user, &path).await.status, expected, "{}", user.username);
  }
  app.stop().await;
}

#[tokio::test]
async fn creating_switching_and_deleting_a_team_calendar_is_audited() {
  let app = app!();
  let scene = scene(&app).await;
  let calendar = team_calendar(&app, &scene, "encrypted").await;
  let switched = app
    .put(
      &scene.alice,
      &format!("/calendars/{calendar}/protection"),
      json!({"protection": "server_readable", "counter": 1}),
    )
    .await;
  assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
  let deleted = app.delete(&scene.alice, &format!("/calendars/{calendar}")).await;
  assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);

  for action in [
    "team_calendar_created",
    "team_calendar_protection_changed",
    "team_calendar_deleted",
  ] {
    let entries = audit(&app, &scene.bob, action).await;
    assert_eq!(entries.len(), 1, "{action}");
    assert_eq!(entries[0]["target_id"], calendar.as_str(), "{action}");
  }
  let switch = &audit(&app, &scene.bob, "team_calendar_protection_changed").await[0];
  assert!(switch["detail"].as_str().unwrap().contains("server_readable"));
  app.stop().await;
}

#[tokio::test]
async fn server_admins_see_and_revoke_a_persons_caldav_access() {
  let app = app!();
  let scene = scene(&app).await;
  let readable = app
    .post(
      &scene.carol,
      "/me/calendars",
      json!({"protection": "server_readable", "details": {"form": "plain", "name": "Work"}, "is_default": false}),
    )
    .await;
  assert_eq!(readable.status, StatusCode::OK, "{}", readable.body);
  let created = app
    .post(
      &scene.carol,
      "/me/calendar-access/app-passwords",
      json!({"name": "Laptop", "mode": "read", "reach": {"kind": "selected", "calendars": [readable.id()]}}),
    )
    .await;
  assert_eq!(created.status, StatusCode::OK, "{}", created.body);
  let access = created.body["access"]["id"].as_str().unwrap().to_owned();

  let path = format!("/admin/users/{}/calendar-access", scene.carol_id);
  for user in [&scene.alice, &scene.carol, &scene.eve] {
    // alice owns the workspace and is its admin too; the others aren't admins.
    let status = app.get(user, &path).await.status;
    let expected = if user.username == scene.alice.username {
      StatusCode::OK
    } else {
      StatusCode::FORBIDDEN
    };
    assert_eq!(status, expected, "{}", user.username);
  }
  let listed = app.get(&scene.bob, &path).await;
  assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
  assert_eq!(listed.body["tokens"][0]["name"], "Laptop");
  assert!(
    !listed
      .body
      .to_string()
      .contains(created.body["secret"].as_str().unwrap()),
    "no secret"
  );

  assert_eq!(
    app.delete(&scene.eve, &format!("{path}/{access}")).await.status,
    StatusCode::FORBIDDEN
  );
  let revoked = app.delete(&scene.bob, &format!("{path}/{access}")).await;
  assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{}", revoked.body);
  assert_eq!(
    app.get(&scene.carol, "/me/calendar-access").await.body["tokens"],
    json!([])
  );
  assert_eq!(
    app.delete(&scene.bob, &format!("{path}/{access}")).await.status,
    StatusCode::NOT_FOUND,
    "gone already"
  );
  let entries = audit(&app, &scene.bob, "calendar_access_revoked").await;
  assert_eq!(entries.len(), 1);
  assert!(entries[0]["detail"].as_str().unwrap().contains("by_admin"));
  assert_eq!(audit(&app, &scene.bob, "calendar_access_created").await.len(), 1);
  app.stop().await;
}

#[tokio::test]
async fn a_leavers_meetings_are_listed_to_whoever_may_cancel_them() {
  let mailer = Arc::new(FakeMailer::default());
  let Some(app) = TestApp::start_with_meetings(&meetings_config(), mailer).await else {
    return;
  };
  let scene = scene(&app).await;
  let scheduled = app
    .post(
      &scene.carol,
      "/meetings",
      json!({
        "title": "Planning",
        "starts_at": STARTS_AT,
        "ends_at": ENDS_AT,
        "invitees": [],
        "space_id": scene.space,
      }),
    )
    .await;
  assert_eq!(scheduled.status, StatusCode::CREATED, "{}", scheduled.body);
  let meeting = scheduled.id();
  assert!(
    left_behind(&app, &scene.bob).await.is_empty(),
    "the organizer is still here"
  );

  let deactivated = app
    .post(
      &scene.bob,
      &format!("/admin/users/{}/deactivate", scene.carol_id),
      json!({}),
    )
    .await;
  assert!(deactivated.status.is_success(), "{}", deactivated.body);
  // Server admins see all, the space's admin those of the space; nobody else.
  for user in [&scene.bob, &scene.alice] {
    let listed = left_behind(&app, user).await;
    assert_eq!(listed.len(), 1, "{}", user.username);
    assert_eq!(listed[0]["meeting_id"], meeting.as_str());
    assert_eq!(listed[0]["title"], "Planning");
  }
  for user in [&scene.eve, &scene.gina] {
    assert!(left_behind(&app, user).await.is_empty(), "{}", user.username);
  }
  let cancel = format!("/meetings/{meeting}/cancel-left-behind");
  assert_eq!(
    app.post(&scene.eve, &cancel, json!({})).await.status,
    StatusCode::FORBIDDEN
  );
  let cancelled = app.post(&scene.alice, &cancel, json!({})).await;
  assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
  assert_eq!(cancelled.body["status"], "cancelled");
  assert!(left_behind(&app, &scene.bob).await.is_empty(), "taken care of");
  assert_eq!(
    audit(&app, &scene.bob, "left_behind_meeting_cancelled")
      .await
      .len(),
    1
  );
  app.stop().await;
}

#[tokio::test]
async fn personal_calendars_go_with_a_deleted_account_and_team_calendars_stay() {
  let app = app!();
  let scene = scene(&app).await;
  let team = team_calendar(&app, &scene, "encrypted").await;
  let personal = app
    .post(
      &scene.carol,
      "/me/calendars",
      json!({"protection": "encrypted", "details": {"form": "plain", "name": "Private"}, "is_default": false}),
    )
    .await;
  assert_eq!(personal.status, StatusCode::OK, "{}", personal.body);
  let deleted = app
    .delete(&scene.bob, &format!("/admin/users/{}", scene.carol_id))
    .await;
  assert!(deleted.status.is_success(), "{}", deleted.body);

  let count = |id: String| {
    let pool = app.sql_pool().clone();
    async move {
      teamcraft_db::testing::sqlx::query_scalar::<_, i64>("SELECT count(*) FROM calendars WHERE id = $1")
        .bind(id.parse::<i64>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap()
    }
  };
  assert_eq!(count(personal.id()).await, 0, "the personal calendar went");
  assert_eq!(count(team).await, 1, "the team calendar stays with the team");
  app.stop().await;
}

#[tokio::test]
async fn the_free_busy_and_caldav_limits_are_runtime_settings() {
  let app = app!();
  let scene = scene(&app).await;
  let current = app.get(&scene.bob, "/admin/settings").await.body;
  let mut limits = current["limits"].clone();
  for (name, default) in [
    ("max_busy_sources_per_user", 50),
    ("max_busy_records_per_user", 5000),
    ("max_busy_record_dates", 500),
    ("max_free_busy_users", 50),
    ("max_free_busy_range_days", 62),
    ("max_calendar_access_per_user", 20),
    ("max_calendars_per_access", 50),
    ("max_calendar_shares", 50),
  ] {
    assert_eq!(limits[name], default, "{name}");
  }
  for (name, value) in [
    ("max_busy_sources_per_user", 7),
    ("max_busy_records_per_user", 700),
    ("max_busy_record_dates", 70),
    ("max_free_busy_users", 17),
    ("max_free_busy_range_days", 31),
    ("max_calendar_access_per_user", 1),
    ("max_calendars_per_access", 2),
    ("max_calendar_shares", 3),
  ] {
    limits[name] = json!(value);
  }
  let saved = app
    .put(
      &scene.bob,
      "/admin/settings",
      json!({"section": "limits", "values": limits}),
    )
    .await;
  assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
  let read = app.get(&scene.bob, "/admin/settings").await.body;
  assert_eq!(read["limits"], limits, "the round trip keeps every value");
  let in_force = app.state.settings.get().limits.clone();
  assert_eq!(
    (
      in_force.max_busy_sources_per_user,
      in_force.max_free_busy_range_days,
      in_force.max_calendars_per_access
    ),
    (7, 31, 2)
  );

  // The server reads them at once: one token per person now.
  let readable = app
    .post(
      &scene.carol,
      "/me/calendars",
      json!({"protection": "server_readable", "details": {"form": "plain", "name": "Work"}, "is_default": false}),
    )
    .await;
  let calendar = readable.id();
  let body =
    json!({"name": "Laptop", "mode": "read", "reach": {"kind": "selected", "calendars": [calendar]}});
  let first = app
    .post(&scene.carol, "/me/calendar-access/app-passwords", body.clone())
    .await;
  assert_eq!(first.status, StatusCode::OK, "{}", first.body);
  let second = app
    .post(&scene.carol, "/me/calendar-access/app-passwords", body)
    .await;
  assert_eq!(second.status, StatusCode::CONFLICT, "{}", second.body);

  for (name, value) in [
    ("max_free_busy_range_days", 0),
    ("max_calendar_access_per_user", 201),
    ("max_calendars_per_access", 0),
    ("max_busy_records_per_user", 99),
  ] {
    let mut wrong = limits.clone();
    wrong[name] = json!(value);
    let refused = app
      .put(
        &scene.bob,
        "/admin/settings",
        json!({"section": "limits", "values": wrong}),
      )
      .await;
    assert_eq!(
      refused.status,
      StatusCode::BAD_REQUEST,
      "{name}: {}",
      refused.body
    );
  }
  app.stop().await;
}

async fn scene(app: &TestApp) -> Scene {
  let (alice, carol, gina, eve, bob) = (owner(), member("carol"), guest("gina"), member("eve"), admin());
  let space = create_space(app, &alice, "Team", "invite_only").await;
  let carol_id = user_id(app, &carol).await;
  let gina_id = user_id(app, &gina).await;
  user_id(app, &eve).await;
  user_id(app, &bob).await;
  add_space_member(app, &alice, &space, &carol_id, "member").await;
  add_space_member(app, &alice, &space, &gina_id, "guest").await;
  Scene {
    space,
    alice,
    carol,
    carol_id,
    gina,
    eve,
    bob,
  }
}

async fn team_calendar(app: &TestApp, scene: &Scene, protection: &str) -> String {
  let reply = app
    .post(
      &scene.alice,
      &format!("/spaces/{}/calendars", scene.space),
      json!({"protection": protection, "name": "Team", "anchor": "YW5jaG9y"}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

fn sealed_put(device: &str) -> Value {
  json!({
    "device_id": device,
    "base_revision": 0,
    "entry_kind": "event",
    "payload": {"form": "sealed", "content_key_id": "AQ==", "ciphertext": "b25l"},
  })
}

async fn audit(app: &TestApp, admin: &TestUser, action: &str) -> Vec<Value> {
  let reply = app.get(admin, &format!("/admin/audit?action={action}")).await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["entries"].as_array().unwrap().clone()
}

async fn left_behind(app: &TestApp, user: &TestUser) -> Vec<Value> {
  let reply = app.get(user, "/meetings/left-behind").await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["meetings"].as_array().unwrap().clone()
}

fn meetings_config() -> MeetingsConfig {
  MeetingsConfig {
    public_base_url: "https://chat.example.com".into(),
    organizer_fallback_address: "meetings@example.com".into(),
    maybe_legacy_caldav: None,
    max_invitees: 5,
    guest_token_secret: "0123456789abcdef0123456789abcdef".to_owned().into(),
    guest_grace_secs: 7200,
    max_shared_link_guests: 50,
    start_ring_lead_secs: 3600,
    maybe_inbox_token: None,
    smtp: None,
    mail_texts: MailTexts::default(),
  }
}
