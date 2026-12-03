//! Meeting guests leave with the call (docs/meetings.md, "Guests in the browser"): the call's end
//! ends them, a lost connection may come back within `guest_reconnect_secs`, and "End for
//! everyone" ends them also for a series. Against a real server, Postgres and a stand-in for the
//! SFU's control endpoint (`--features integration`, needs `DATABASE_URL`).
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode as HttpStatus;
use axum::routing::post;
use common::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use teamcraft_server::config::{CallsConfig, MailTexts, MeetingsConfig};
use teamcraft_server::services::meeting_guests::sweep_absent_guests_at;
use teamcraft_server::testing::{TestApp, TestUser};
use time::OffsetDateTime;

const SIGNING_KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAxxS2yuWa9SUUAfZhI0772UQ48VXZLz45+L2A5IfcWA
-----END PRIVATE KEY-----
";
const SFU_TOKEN: &str = "sfu-registration-token-for-tests";
const STARTS_AT: i64 = 1_893_488_400_000;
const ENDS_AT: i64 = STARTS_AT + 3_600_000;
/// The default `guest_reconnect_secs`.
const WINDOW: time::Duration = time::Duration::seconds(600);

type Seen = Arc<Mutex<Vec<Value>>>;

/// A host's meeting with an admitted guest; the host is in its call.
struct Scene {
  app: TestApp,
  host: TestUser,
  host_id: String,
  host_device: String,
  /// An invitee of the meeting, not in the call.
  carol: TestUser,
  carol_id: String,
  meeting: String,
  chat: String,
  call: String,
  guest_token: String,
  guest_id: String,
  guest_device: String,
  seen: Seen,
}

#[tokio::test]
async fn the_last_member_leaving_ends_the_call_for_the_guests() {
  let Some(s) = scene(None).await else { return };
  report(&s.app, "joined", &s.call, &s.guest_id, &s.guest_device).await;

  report(&s.app, "left", &s.call, &s.host_id, &s.host_device).await;

  // Stopped before the guests are evicted, so their pages hear the meeting ended.
  let stopped = s.seen.lock().unwrap().first().cloned().unwrap();
  assert_eq!(stopped["action"], "end");
  assert_eq!(stopped["by_user_id"], s.host_id.as_str());
  assert_session_over(&s).await;
  s.app.stop().await;
}

#[tokio::test]
async fn the_calls_end_also_ends_guests_who_were_only_in_the_chat() {
  let Some(s) = scene(None).await else { return };

  report(&s.app, "left", &s.call, &s.host_id, &s.host_device).await;

  assert!(s.seen.lock().unwrap().is_empty(), "no call is left to stop");
  assert_session_over(&s).await;
  s.app.stop().await;
}

#[tokio::test]
async fn a_guest_leaving_keeps_the_others_and_a_member_staying_keeps_the_guests() {
  let Some(s) = scene(None).await else { return };
  let carol_device = register_device(&s.app, &s.carol).await;
  report(&s.app, "joined", &s.call, &s.carol_id, &carol_device).await;
  report(&s.app, "joined", &s.call, &s.guest_id, &s.guest_device).await;

  report(&s.app, "left", &s.call, &s.guest_id, &s.guest_device).await;
  report(&s.app, "left", &s.call, &s.host_id, &s.host_device).await;

  assert_session_alive(&s).await;
  s.app.stop().await;
}

#[tokio::test]
async fn a_disconnected_guest_may_come_back_within_the_window() {
  let Some(s) = scene(None).await else { return };
  let t0 = now();
  report(&s.app, "joined", &s.call, &s.guest_id, &s.guest_device).await;
  assert_eq!(sweep(&s, t0).await, 0, "in the call");

  // The connection drops: the SFU reports the guest gone after its own grace period.
  report(&s.app, "left", &s.call, &s.guest_id, &s.guest_device).await;
  assert_eq!(sweep(&s, t0).await, 0, "away from now on");
  assert_session_alive(&s).await;
  assert_eq!(sweep(&s, t0 + WINDOW - time::Duration::seconds(1)).await, 0);

  // Back in the call without the lobby: the session still works.
  let rejoined = s
    .app
    .http
    .post(format!(
      "{}/api/v1/conversations/{}/call/join-token",
      s.app.base_url, s.chat
    ))
    .bearer_auth(&s.guest_token)
    .json(&json!({"device_id": s.guest_device}))
    .send()
    .await
    .unwrap();
  assert_eq!(rejoined.status(), StatusCode::OK);
  report(&s.app, "joined", &s.call, &s.guest_id, &s.guest_device).await;
  assert_eq!(sweep(&s, t0 + WINDOW + time::Duration::seconds(1)).await, 0);
  assert_session_alive(&s).await;
  s.app.stop().await;
}

#[tokio::test]
async fn a_guest_away_longer_than_the_window_has_left() {
  let Some(s) = scene(None).await else { return };
  let t0 = now();
  assert_eq!(sweep(&s, t0).await, 0, "the clock starts");
  assert_eq!(sweep(&s, t0 + WINDOW).await, 1);
  assert_eq!(sweep(&s, t0 + WINDOW).await, 0, "once");
  assert_session_over(&s).await;
  s.app.stop().await;
}

#[tokio::test]
async fn the_window_is_an_admin_setting() {
  let Some(s) = scene(None).await else { return };
  let mut rules = s.app.get(&s.host, "/admin/settings").await.body["server_rules"].clone();
  assert_eq!(rules["guest_reconnect_secs"], 600, "the default");
  rules["guest_reconnect_secs"] = json!(10);
  let refused = s
    .app
    .put(
      &s.host,
      "/admin/settings",
      json!({"section": "server_rules", "values": rules.clone()}),
    )
    .await;
  assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
  rules["guest_reconnect_secs"] = json!(60);
  let stored = s
    .app
    .put(
      &s.host,
      "/admin/settings",
      json!({"section": "server_rules", "values": rules}),
    )
    .await;
  assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);

  let t0 = now();
  assert_eq!(sweep(&s, t0).await, 0);
  assert_eq!(sweep(&s, t0 + time::Duration::seconds(60)).await, 1);
  s.app.stop().await;
}

#[tokio::test]
async fn a_restart_starts_every_guests_time_anew() {
  let Some(s) = scene(None).await else { return };
  let t0 = now();
  assert_eq!(sweep(&s, t0).await, 0);
  // What a restart loses: the server's memory of who was away since when.
  s.app
    .state
    .maybe_meetings
    .as_deref()
    .unwrap()
    .guest_absence()
    .clear();
  let later = t0 + WINDOW + time::Duration::seconds(1);
  assert_eq!(sweep(&s, later).await, 0, "the time starts again");
  assert_session_alive(&s).await;
  assert_eq!(sweep(&s, later + WINDOW).await, 1);
  s.app.stop().await;
}

#[tokio::test]
async fn ending_a_series_occurrence_for_everyone_ends_its_guests() {
  let Some(s) = scene(Some(json!({"frequency": "weekly", "interval": 1, "count": 4}))).await else {
    return;
  };
  report(&s.app, "joined", &s.call, &s.guest_id, &s.guest_device).await;

  let ended = s
    .app
    .post(
      &s.host,
      &format!("/meetings/{}/controls", s.meeting),
      json!({"action": "end"}),
    )
    .await;

  assert_eq!(ended.status, StatusCode::NO_CONTENT, "{}", ended.body);
  assert_eq!(s.seen.lock().unwrap().first().unwrap()["action"], "end");
  assert_session_over(&s).await;
  let meeting = s.app.get(&s.host, &format!("/meetings/{}", s.meeting)).await;
  assert_eq!(meeting.body["status"], "scheduled", "the series goes on");
  s.app.stop().await;
}

async fn scene(maybe_recurrence: Option<Value>) -> Option<Scene> {
  let (control_url, seen) = fake_sfu().await;
  let app =
    TestApp::start_with_meetings_and_calls(&meetings_config(), &calls_config(control_url), SIGNING_KEY_PEM)
      .await?;
  let host = owner();
  let host_id = user_id(&app, &host).await;
  let host_device = register_device(&app, &host).await;
  let carol = member("carol");
  let carol_id = user_id(&app, &carol).await;
  let mut body = json!({
    "title": "Customer call", "starts_at": STARTS_AT, "ends_at": ENDS_AT, "has_lobby": true,
    "invitees": [{"kind": "user", "user_id": carol_id}],
  });
  if let Some(recurrence) = maybe_recurrence {
    body["recurrence"] = recurrence;
  }
  let created = app.post(&host, "/meetings", body).await;
  assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
  let meeting = created.body["id"].as_str().unwrap().to_owned();
  let chat = created.body["conversation_id"].as_str().unwrap().to_owned();
  let link = app
    .put(
      &host,
      &format!("/meetings/{meeting}/shared-guest-link"),
      json!({}),
    )
    .await;
  assert_eq!(link.status, StatusCode::OK, "{}", link.body);
  let link_token = link.body["join_url"]
    .as_str()
    .unwrap()
    .split("/meeting/")
    .nth(1)
    .unwrap()
    .split(['#', '?'])
    .next()
    .unwrap()
    .to_owned();
  let joined = app
    .http
    .post(format!("{}/api/v1/meetings/join", app.base_url))
    .json(&json!({"link_token": link_token, "display_name": "Gus"}))
    .send()
    .await
    .unwrap();
  assert_eq!(joined.status(), StatusCode::OK);
  let joined: Value = joined.json().await.unwrap();
  let guest_token = joined["guest_token"].as_str().unwrap().to_owned();
  let guest_id = joined["user_id"].as_str().unwrap().to_owned();
  let admitted = app
    .post(
      &host,
      &format!("/meetings/{meeting}/lobby/{guest_id}/admit"),
      json!({}),
    )
    .await;
  assert_eq!(admitted.status, StatusCode::NO_CONTENT, "{}", admitted.body);
  let device = app
    .http
    .post(format!("{}/api/v1/devices", app.base_url))
    .bearer_auth(&guest_token)
    .json(&json!({"name": "browser", "public_key": "cHVibGlj", "cross_signature": "c2ln"}))
    .send()
    .await
    .unwrap();
  assert_eq!(device.status(), StatusCode::CREATED);
  let guest_device = device.json::<Value>().await.unwrap()["id"]
    .as_str()
    .unwrap()
    .to_owned();
  let token = app
    .post(
      &host,
      &format!("/conversations/{chat}/call/join-token"),
      json!({"device_id": host_device}),
    )
    .await;
  assert_eq!(token.status, StatusCode::OK, "{}", token.body);
  let call = token.body["call_id"].as_str().unwrap().to_owned();
  report(&app, "joined", &call, &host_id, &host_device).await;
  Some(Scene {
    app,
    host,
    host_id,
    host_device,
    carol,
    carol_id,
    meeting,
    chat,
    call,
    guest_token,
    guest_id,
    guest_device,
    seen,
  })
}

async fn sweep(s: &Scene, at: OffsetDateTime) -> usize {
  sweep_absent_guests_at(&s.app.state, at).await.unwrap()
}

async fn assert_session_over(s: &Scene) {
  let (status, _) = guest_get(s, &format!("/meetings/{}", s.meeting)).await;
  assert!(
    matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
    "the guest's session is over: {status}"
  );
  let members = s
    .app
    .get(&s.host, &format!("/conversations/{}/members", s.chat))
    .await;
  assert!(!members.body.to_string().contains(&s.guest_id), "out of the chat");
}

async fn assert_session_alive(s: &Scene) {
  let (status, body) = guest_get(s, &format!("/meetings/{}", s.meeting)).await;
  assert_eq!(status, StatusCode::OK, "{body}");
}

async fn guest_get(s: &Scene, path: &str) -> (StatusCode, Value) {
  let response = s
    .app
    .http
    .request(Method::GET, format!("{}/api/v1{path}", s.app.base_url))
    .bearer_auth(&s.guest_token)
    .send()
    .await
    .unwrap();
  let status = response.status();
  (status, response.json().await.unwrap_or(Value::Null))
}

async fn report(app: &TestApp, action: &str, call: &str, user: &str, device: &str) {
  let status = app
    .http
    .post(format!(
      "{}/api/internal/v1/calls/participants/{action}",
      app.base_url
    ))
    .bearer_auth(SFU_TOKEN)
    .json(&json!({"call_id": call, "user_id": user, "device_id": device}))
    .send()
    .await
    .unwrap()
    .status();
  assert_eq!(status, StatusCode::NO_CONTENT);
}

/// A stand-in for the SFU's control endpoint that records what it was told.
async fn fake_sfu() -> (String, Seen) {
  async fn handler(State(seen): State<Seen>, body: String) -> HttpStatus {
    seen.lock().unwrap().push(serde_json::from_str(&body).unwrap());
    HttpStatus::NO_CONTENT
  }
  let seen: Seen = Arc::default();
  let app = Router::new()
    .route("/internal/v1/calls/control", post(handler))
    .with_state(seen.clone());
  let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
  let url = format!("http://{}", listener.local_addr().unwrap());
  tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
  (url, seen)
}

fn now() -> OffsetDateTime {
  OffsetDateTime::now_utc()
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

fn calls_config(control_url: String) -> CallsConfig {
  CallsConfig {
    sfu_url: "https://sfu.example.com:4433/call".into(),
    sfu_fallback_enabled: true,
    maybe_sfu_fallback_url: None,
    issuer: teamcraft_server::testing::TEST_ISSUER.into(),
    signing_key_path: PathBuf::from("unused.pem"),
    join_token_ttl_secs: 60,
    call_idle_secs: 3600,
    maybe_sfu_registration_token: Some(SFU_TOKEN.to_owned().into()),
    ring_timeout_secs: 30,
    maybe_sfu_control_url: Some(control_url),
    maybe_sfu_certificate_sha256: None,
    roster_grace_secs: 60,
    roster_timeout_secs: 120,
    max_devices_per_user_per_call: 3,
    probe_ticket_ttl_secs: 30,
    probe_tickets_per_device_per_minute: 6,
  }
}
