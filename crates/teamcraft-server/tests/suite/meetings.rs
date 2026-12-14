//! Meetings: scheduling, invitations, invitees, answers and the meeting chat against a real
//! server and Postgres (`--features integration`, needs `DATABASE_URL`).
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_db::testing::sqlx;
use teamcraft_server::config::{MailTexts, MeetingsConfig};
use teamcraft_server::meetings::ical::Method;
use teamcraft_server::testing::{FakeMailer, Reply, TestApp, TestUser};

const GUEST_SECRET: &str = "0123456789abcdef0123456789abcdef";
const INBOX_TOKEN: &str = "inbox-token-for-tests";
const BASE_URL: &str = "https://chat.example.com";
/// 2030-01-01 09:00 UTC and one hour later, far enough in the future for every test.
const STARTS_AT: i64 = 1_893_488_400_000;
const ENDS_AT: i64 = STARTS_AT + 3_600_000;

fn config() -> MeetingsConfig {
  MeetingsConfig {
    public_base_url: BASE_URL.into(),
    organizer_fallback_address: "meetings@example.com".into(),
    maybe_legacy_caldav: None,
    max_invitees: 5,
    guest_token_secret: GUEST_SECRET.to_owned().into(),
    guest_grace_secs: 7200,
    max_shared_link_guests: 50,
    start_ring_lead_secs: 3600,
    maybe_inbox_token: Some(INBOX_TOKEN.to_owned().into()),
    smtp: None,
    mail_texts: MailTexts::default(),
  }
}

async fn start() -> Option<(TestApp, Mailbox)> {
  let (app, mailbox, _) = start_with_mail().await?;
  Some((app, mailbox))
}

async fn start_with_mail() -> Option<(TestApp, Mailbox, Arc<FakeMailer>)> {
  let mailer = Arc::new(FakeMailer::default());
  let app = TestApp::start_with_meetings(&config(), mailer.clone()).await?;
  Some((app, Mailbox(mailer.clone()), mailer))
}

/// What an invitee's calendar learns of a meeting: the iCalendar object of the newest invitation
/// mail about it (the server writes no calendar of its own, docs/calendar.md §6.4).
struct Mailbox(Arc<FakeMailer>);

impl Mailbox {
  /// The meeting as the newest mail about the whole meeting has it; `None` before any mail and
  /// after a cancellation of the whole meeting.
  fn event(&self, id: &str) -> Option<String> {
    let uid = format!("UID:{id}@");
    let newest = self
      .0
      .sent()
      .into_iter()
      .rev()
      .find(|mail| mail.ics.contains(&uid) && !mail.ics.contains("RECURRENCE-ID"))?;
    (newest.method != Method::Cancel).then_some(newest.ics)
  }

  /// How many mails went out.
  fn count(&self) -> usize {
    self.0.sent().len()
  }
}

macro_rules! app {
  () => {
    match start().await {
      Some(parts) => parts,
      None => return,
    }
  };
}

async fn schedule(app: &TestApp, organizer: &TestUser, invitees: Value) -> Reply {
  app
    .post(
      organizer,
      "/meetings",
      json!({
        "title": "Sprint review",
        "description": "Demo and planning",
        "starts_at": STARTS_AT,
        "ends_at": ENDS_AT,
        "invitees": invitees,
      }),
    )
    .await
}

fn unfolded(ics: &str) -> String {
  ics.replace("\r\n ", "")
}

mod scheduling {
  use super::*;

  #[tokio::test]
  async fn a_meeting_gets_a_chat_an_invitation_and_a_join_link() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let alice_id = user_id(&app, &alice).await;

    let reply = schedule(
      &app,
      &alice,
      json!([
        {"kind": "user", "user_id": bob_id},
        {"kind": "external", "email": "Gus@Example.org", "name": "Gus Guest"},
      ]),
    )
    .await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let meeting = &reply.body;
    let id = reply.id();
    assert_eq!(meeting["title"], "Sprint review");
    assert_eq!(
      (meeting["kind"].as_str(), meeting["status"].as_str()),
      (Some("scheduled"), Some("scheduled"))
    );
    assert_eq!(meeting["has_lobby"], true);
    assert_eq!(meeting["organizer_user_id"], alice_id.as_str());
    // The link names an unguessable token, not the meeting's ID (#987).
    let token = link_token(meeting);
    assert_ne!(token, id);
    let attendees = meeting["attendees"].as_array().unwrap();
    assert_eq!(attendees.len(), 2);
    assert!(attendees.iter().all(|a| a["rsvp"] == "needs_action"));
    assert!(
      attendees
        .iter()
        .any(|a| a["email"] == "gus@example.org" && a["name"] == "Gus Guest")
    );
    assert!(attendees.iter().any(|a| a["user_id"] == bob_id.as_str()));

    // The meeting chat: organizer and invited users are members, the external invitee is not.
    let chat = meeting["conversation_id"].as_str().unwrap();
    let conversation = app.get(&bob, &format!("/conversations/{chat}")).await;
    assert_eq!(conversation.status, StatusCode::OK, "{}", conversation.body);
    assert_eq!(conversation.body["kind"], "meeting");
    assert_eq!(
      app
        .get(&member("eve"), &format!("/conversations/{chat}"))
        .await
        .status,
      StatusCode::NOT_FOUND
    );

    // The invitation's iCalendar object.
    let ics = unfolded(&calendar.event(&id).expect("event stored"));
    assert!(ics.contains(&format!("UID:{id}@chat.example.com")), "{ics}");
    assert!(ics.contains("DTSTART:20300101T090000Z") && ics.contains("DTEND:20300101T100000Z"));
    assert!(ics.contains("SUMMARY;LANGUAGE=en:Sprint review"));
    assert!(ics.contains(&format!("URL:{BASE_URL}/meeting/{token}")), "{ics}");
    assert!(ics.contains("mailto:gus@example.org") && ics.contains("mailto:bob@example.com"));
    assert!(
      ics.contains("ORGANIZER;CN=alice:mailto:alice@example.com"),
      "{ics}"
    );
    assert!(ics.contains("METHOD:REQUEST"));
    app.stop().await;
  }

  #[tokio::test]
  async fn recurrence_is_stored_returned_and_mailed() {
    let (app, calendar) = app!();
    let alice = owner();

    let reply = app
      .post(
        &alice,
        "/meetings",
        json!({
          "title": "Standup", "starts_at": STARTS_AT, "ends_at": ENDS_AT,
          "invitees": [{"kind": "external", "email": "gus@example.org"}],
          "recurrence": {"frequency": "weekly", "interval": 2, "count": 6},
        }),
      )
      .await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(
      reply.body["recurrence"],
      json!({"frequency": "weekly", "interval": 2, "count": 6})
    );
    let ics = calendar.event(&reply.id()).unwrap();
    assert!(ics.contains("RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=6"), "{ics}");
    app.stop().await;
  }

  #[tokio::test]
  async fn invalid_requests_are_rejected() {
    let (app, calendar) = app!();
    let alice = owner();
    let base = |patch: Value| {
      let mut body = json!({"title": "Sync", "starts_at": STARTS_AT, "ends_at": ENDS_AT});
      for (key, value) in patch.as_object().unwrap() {
        body[key] = value.clone();
      }
      body
    };
    let too_many: Vec<Value> = (0..6)
      .map(|n| json!({"kind": "external", "email": format!("p{n}@example.org")}))
      .collect();
    for (what, body) in [
      ("blank title", base(json!({"title": "  "}))),
      ("end before start", base(json!({"ends_at": STARTS_AT - 1}))),
      (
        "bad address",
        base(json!({"invitees": [{"kind": "external", "email": "nobody"}]})),
      ),
      (
        "unknown user",
        base(json!({"invitees": [{"kind": "user", "user_id": "12345"}]})),
      ),
      ("too many invitees", base(json!({"invitees": too_many}))),
      (
        "bad recurrence",
        base(json!({"recurrence": {"frequency": "daily", "interval": 0}})),
      ),
      (
        "unknown invitee kind",
        base(json!({"invitees": [{"kind": "robot"}]})),
      ),
    ] {
      let reply = app.post(&alice, "/meetings", body).await;
      assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{what}: {}", reply.body);
    }
    assert!(calendar.count() == 0, "nothing reaches the calendar");
    app.stop().await;
  }

  #[tokio::test]
  async fn guests_cannot_schedule_and_unconfigured_servers_say_so() {
    let (app, _) = app!();
    let reply = schedule(&app, &guest("gina"), json!([])).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    app.stop().await;

    let Some(plain) = TestApp::start().await else {
      return;
    };
    let reply = schedule(&plain, &owner(), json!([])).await;
    assert_eq!(
      (reply.status, reply.error_code()),
      (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
    );
    plain.stop().await;
  }
}

mod visibility {
  use super::*;

  /// An instance without meetings lists none instead of answering "unavailable": the apps'
  /// calendar read the 503 as an outage and asked again every minute, also hidden in the tray.
  #[tokio::test]
  async fn an_instance_without_meetings_lists_none() {
    let Some(app) = TestApp::start().await else {
      return;
    };
    let alice = owner();
    let listed = app.get(&alice, "/meetings").await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["meetings"], json!([]), "{}", listed.body);
    assert!(listed.body["server_now"].is_i64(), "{}", listed.body);
    // Scheduling still says why it can't.
    let refused = schedule(&app, &alice, json!([])).await;
    assert_eq!(
      refused.status,
      StatusCode::SERVICE_UNAVAILABLE,
      "{}",
      refused.body
    );
  }

  #[tokio::test]
  async fn organizer_and_invitees_see_the_meeting_and_hear_about_changes() {
    let (app, _) = app!();
    let (alice, bob, eve) = (owner(), member("bob"), member("eve"));
    let bob_id = user_id(&app, &bob).await;
    let (bob_device, eve_device) = (
      register_device(&app, &bob).await,
      register_device(&app, &eve).await,
    );
    let mut bob_socket = ws::connect(&app, &bob, &bob_device).await;
    let mut eve_socket = ws::connect(&app, &eve, &eve_device).await;
    ws::events(&mut bob_socket, Duration::from_millis(300)).await;
    ws::events(&mut eve_socket, Duration::from_millis(100)).await;

    let id = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}]))
      .await
      .id();

    let seen = meeting_updates(&ws::events(&mut bob_socket, Duration::from_millis(500)).await);
    assert_eq!(seen, std::slice::from_ref(&id));
    assert!(meeting_updates(&ws::events(&mut eve_socket, Duration::from_millis(300)).await).is_empty());
    for user in [&alice, &bob] {
      assert_eq!(
        app.get(user, &format!("/meetings/{id}")).await.status,
        StatusCode::OK
      );
      let listed = app.get(user, "/meetings").await;
      assert_eq!(listed.body["meetings"][0]["id"], id.as_str());
    }
    assert_eq!(
      app.get(&eve, &format!("/meetings/{id}")).await.status,
      StatusCode::NOT_FOUND
    );
    assert!(
      app.get(&eve, "/meetings").await.body["meetings"]
        .as_array()
        .unwrap()
        .is_empty()
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn the_list_is_filtered_by_time_and_ordered() {
    let (app, _) = app!();
    let alice = owner();
    let later = app
      .post(
        &alice,
        "/meetings",
        json!({"title": "Later", "starts_at": STARTS_AT + 86_400_000, "ends_at": ENDS_AT + 86_400_000}),
      )
      .await
      .id();
    let first = schedule(&app, &alice, json!([])).await.id();

    let all = app.get(&alice, "/meetings").await;
    let ids: Vec<_> = all.body["meetings"]
      .as_array()
      .unwrap()
      .iter()
      .map(|m| m["id"].as_str().unwrap().to_owned())
      .collect();
    assert_eq!(ids, [first.clone(), later.clone()]);

    let early = app.get(&alice, &format!("/meetings?to={}", STARTS_AT + 1)).await;
    assert_eq!(early.body["meetings"].as_array().unwrap().len(), 1);
    let past = app
      .get(&alice, &format!("/meetings?from={}", ENDS_AT + 86_400_000 + 1))
      .await;
    assert!(past.body["meetings"].as_array().unwrap().is_empty());
    app.stop().await;
  }
}

mod changes {
  use super::*;

  #[tokio::test]
  async fn the_organizer_changes_time_title_and_invitees_and_the_calendar_follows() {
    let (app, calendar) = app!();
    let (alice, bob, carol) = (owner(), member("bob"), member("carol"));
    let (bob_id, carol_id) = (user_id(&app, &bob).await, user_id(&app, &carol).await);
    let created = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}])).await;
    let (id, chat) = (
      created.id(),
      created.body["conversation_id"].as_str().unwrap().to_owned(),
    );

    let reply = app
      .patch(
        &alice,
        &format!("/meetings/{id}"),
        json!({
          "title": "Sprint review (moved)",
          "starts_at": STARTS_AT + 7_200_000,
          "ends_at": ENDS_AT + 7_200_000,
          "invitees": [{"kind": "user", "user_id": carol_id}],
        }),
      )
      .await;

    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["title"], "Sprint review (moved)");
    let ics = unfolded(&calendar.event(&id).unwrap());
    assert!(
      ics.contains("SUMMARY;LANGUAGE=en:Sprint review (moved)") && ics.contains("DTSTART:20300101T110000Z")
    );
    assert!(ics.contains("SEQUENCE:1"), "{ics}");
    assert!(ics.contains("carol@example.com") && !ics.contains("bob@example.com"));
    // bob left the chat and the meeting, carol joined.
    assert_eq!(
      app.get(&bob, &format!("/conversations/{chat}")).await.status,
      StatusCode::NOT_FOUND
    );
    assert_eq!(
      app.get(&carol, &format!("/conversations/{chat}")).await.status,
      StatusCode::OK
    );
    assert_eq!(
      app.get(&bob, &format!("/meetings/{id}")).await.status,
      StatusCode::NOT_FOUND
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn invitees_keep_their_answer_when_the_list_is_resent() {
    let (app, _) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let id = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}]))
      .await
      .id();
    app
      .put(
        &bob,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "accepted"}),
      )
      .await;

    let reply = app
      .patch(
        &alice,
        &format!("/meetings/{id}"),
        json!({"invitees": [{"kind": "user", "user_id": bob_id}, {"kind": "external", "email": "x@example.org"}]}),
      )
      .await;

    let rsvps: Vec<_> = reply.body["attendees"]
      .as_array()
      .unwrap()
      .iter()
      .map(|a| a["rsvp"].as_str().unwrap().to_owned())
      .collect();
    assert_eq!(rsvps, ["accepted", "needs_action"]);
    app.stop().await;
  }

  #[tokio::test]
  async fn only_the_organizer_may_change_or_cancel() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let id = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}]))
      .await
      .id();

    let patch = app
      .patch(&bob, &format!("/meetings/{id}"), json!({"title": "Mine now"}))
      .await;
    let cancel = app.delete(&bob, &format!("/meetings/{id}")).await;
    let eve_patch = app
      .patch(&member("eve"), &format!("/meetings/{id}"), json!({"title": "x"}))
      .await;

    assert_eq!(
      (patch.status, cancel.status, eve_patch.status),
      (
        StatusCode::FORBIDDEN,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND
      )
    );
    assert!(
      calendar
        .event(&id)
        .unwrap()
        .contains("SUMMARY;LANGUAGE=en:Sprint review")
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn cancelling_removes_the_event_archives_the_chat_and_locks_the_meeting() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let created = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}])).await;
    let (id, chat) = (
      created.id(),
      created.body["conversation_id"].as_str().unwrap().to_owned(),
    );

    let cancelled = app.delete(&alice, &format!("/meetings/{id}")).await;

    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    assert_eq!(cancelled.body["status"], "cancelled");
    assert!(calendar.event(&id).is_none(), "the event left the calendar");
    let conversation = app.get(&bob, &format!("/conversations/{chat}")).await;
    assert_eq!(conversation.body["is_archived"], true, "{}", conversation.body);
    assert_eq!(
      app.delete(&alice, &format!("/meetings/{id}")).await.status,
      StatusCode::CONFLICT
    );
    assert_eq!(
      app
        .patch(&alice, &format!("/meetings/{id}"), json!({"title": "x"}))
        .await
        .status,
      StatusCode::CONFLICT
    );
    // Invitees still see it (struck through), so they learn it was cancelled.
    assert_eq!(
      app.get(&bob, &format!("/meetings/{id}")).await.body["status"],
      "cancelled"
    );
    app.stop().await;
  }
}

mod series {

  use super::*;

  const DAY: i64 = 86_400_000;

  async fn daily(app: &TestApp, organizer: &TestUser, recurrence: Value) -> String {
    let reply = app
      .post(
        organizer,
        "/meetings",
        json!({
          "title": "Standup", "starts_at": STARTS_AT, "ends_at": ENDS_AT,
          "invitees": [{"kind": "external", "email": "gus@example.org"}],
          "recurrence": recurrence,
        }),
      )
      .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.id()
  }

  /// The listed occurrences of the first `days` days: start and whether only it is cancelled.
  async fn listed(app: &TestApp, user: &TestUser, days: i64) -> Vec<(i64, String, bool)> {
    let path = format!("/meetings?from={}&to={}", STARTS_AT - 1, STARTS_AT + days * DAY);
    app.get(user, &path).await.body["meetings"]
      .as_array()
      .unwrap()
      .iter()
      .map(|m| {
        (
          m["starts_at"].as_i64().unwrap(),
          m["status"].as_str().unwrap().to_owned(),
          m["is_occurrence_cancelled"].as_bool().unwrap_or(false),
        )
      })
      .collect()
  }

  #[tokio::test]
  async fn a_series_skips_public_holidays_and_keeps_one_when_restored() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), admin());
    let region = app
      .put(
        &bob,
        "/admin/settings",
        json!({"section": "holidays", "values": {"region": "DE"}}),
      )
      .await;
    assert_eq!(region.status, StatusCode::OK, "{}", region.body);
    // Daily from New Year's Day 2030, in UTC (the organizer has no time zone).
    let id = daily(
      &app,
      &alice,
      json!({"frequency": "daily", "interval": 1, "count": 3, "skips_holidays": true}),
    )
    .await;

    let shown = app.get(&alice, &format!("/meetings/{id}")).await;
    assert_eq!(shown.body["recurrence"]["skips_holidays"], true, "{}", shown.body);
    let path = format!("/meetings?from={}&to={}", STARTS_AT - 1, STARTS_AT + 5 * DAY);
    let list = app.get(&alice, &path).await.body["meetings"].clone();
    let holiday = &list[0];
    assert_eq!(holiday["starts_at"], STARTS_AT);
    assert_eq!(holiday["status"], "cancelled");
    assert_eq!(holiday["is_occurrence_cancelled"], true);
    assert_eq!(holiday["is_occurrence_holiday"], true);
    assert_eq!(list[1]["status"], "scheduled");
    assert!(list[1].get("is_occurrence_holiday").is_none());
    let ics = unfolded(&calendar.event(&id).unwrap());
    assert!(ics.contains("EXDATE:20300101T090000Z"), "{ics}");
    // It is off already.
    let cancel = app
      .delete(
        &alice,
        &format!("/meetings/{id}?scope=occurrence&occurrence={STARTS_AT}"),
      )
      .await;
    assert_eq!(cancel.status, StatusCode::CONFLICT);

    let kept = app
      .post(
        &alice,
        &format!("/meetings/{id}/restore"),
        json!({"occurrence": STARTS_AT}),
      )
      .await;
    assert_eq!(kept.status, StatusCode::OK, "{}", kept.body);
    assert!(
      listed(&app, &alice, 5)
        .await
        .iter()
        .all(|entry| entry.1 == "scheduled")
    );
    assert!(!unfolded(&calendar.event(&id).unwrap()).contains("EXDATE"));
    let again = app
      .post(
        &alice,
        &format!("/meetings/{id}/restore"),
        json!({"occurrence": STARTS_AT}),
      )
      .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    app.stop().await;
  }

  #[tokio::test]
  async fn without_a_region_nothing_is_skipped() {
    let (app, _calendar) = app!();
    let alice = owner();
    daily(
      &app,
      &alice,
      json!({"frequency": "daily", "interval": 1, "count": 3, "skips_holidays": true}),
    )
    .await;
    assert!(
      listed(&app, &alice, 5)
        .await
        .iter()
        .all(|entry| entry.1 == "scheduled")
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn a_holiday_feed_must_be_public_and_shows_how_it_stands() {
    let (app, _calendar) = app!();
    let bob = admin();
    for refused in [
      "https://127.0.0.1/holidays.ics",
      "https://localhost/holidays.ics",
      "http://holidays.example.com/holidays.ics",
    ] {
      let put = app
        .put(
          &bob,
          "/admin/settings",
          json!({"section": "holidays", "values": {"region": "CH-ZH", "feed_url": refused}}),
        )
        .await;
      assert_eq!(put.status, StatusCode::BAD_REQUEST, "{refused}: {}", put.body);
    }
    let put = app
      .put(
        &bob,
        "/admin/settings",
        json!({"section": "holidays", "values": {
          "region": "CH-ZH",
          "feed_url": "https://holidays.example.com/holidays.ics",
          "feed_refresh_secs": 3600,
        }}),
      )
      .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.body);
    assert_eq!(put.body["holidays"]["feed_max_age_secs"], 7 * 86_400);
    // Not fetched yet (no task in tests): no copy, no error.
    assert_eq!(put.body["holiday_feed"]["holidays"], 0, "{}", put.body);
    assert!(put.body["holiday_feed"].get("error").is_none());
    app.stop().await;
  }

  /// Sets the instance's holiday region.
  async fn instance_region(app: &TestApp, region: &str) {
    let put = app
      .put(
        &admin(),
        "/admin/settings",
        json!({"section": "holidays", "values": {"region": region}}),
      )
      .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.body);
  }

  /// Sets the user's own holiday region (`None`: the instance's).
  async fn own_region(app: &TestApp, user: &TestUser, maybe_region: Option<&str>) -> Value {
    let put = app
      .put(user, "/me/holiday-region", json!({"region": maybe_region}))
      .await;
    assert_eq!(put.status, StatusCode::OK, "{}", put.body);
    put.body
  }

  /// The starts of the listed occurrences of `id` that are left out as holidays.
  async fn holidays_of(app: &TestApp, user: &TestUser, id: &str, days: i64) -> Vec<i64> {
    let path = format!("/meetings?from={}&to={}", STARTS_AT - 1, STARTS_AT + days * DAY);
    app.get(user, &path).await.body["meetings"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|m| m["id"] == id && m["is_occurrence_holiday"] == true)
      .map(|m| (m["starts_at"].as_i64().unwrap() - STARTS_AT) / DAY)
      .collect()
  }

  #[tokio::test]
  async fn each_organizer_skips_the_holidays_of_their_own_region() {
    let (app, _calendar) = app!();
    let (alice, bob, carol) = (owner(), admin(), member("carol"));
    let carol_id = user_id(&app, &carol).await;
    instance_region(&app, "DE").await;
    // Alice works in Bavaria; Bob keeps the instance's region (nationwide holidays only).
    own_region(&app, &alice, Some("DE-BY")).await;
    let series = |organizer: &TestUser| {
      let organizer = organizer.clone();
      let app = &app;
      let carol_id = carol_id.clone();
      async move {
        let reply = app
          .post(
            &organizer,
            "/meetings",
            json!({
              "title": "Standup", "starts_at": STARTS_AT, "ends_at": ENDS_AT,
              "invitees": [{"kind": "user", "user_id": carol_id}],
              "recurrence": {"frequency": "daily", "interval": 1, "count": 7, "skips_holidays": true},
            }),
          )
          .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        reply.id()
      }
    };
    let (bavarian, nationwide) = (series(&alice).await, series(&bob).await);

    // Carol is invited to both: New Year's Day for both, Epiphany (6 January) only in Bavaria.
    assert_eq!(holidays_of(&app, &carol, &bavarian, 8).await, vec![0, 5]);
    assert_eq!(holidays_of(&app, &carol, &nationwide, 8).await, vec![0]);
    // The single series answers the same; restoring the Bavarian holiday is possible.
    let epiphany = STARTS_AT + 5 * DAY;
    let cancel = app
      .delete(
        &alice,
        &format!("/meetings/{bavarian}?scope=occurrence&occurrence={epiphany}"),
      )
      .await;
    assert_eq!(cancel.status, StatusCode::CONFLICT, "{}", cancel.body);
    let not_a_holiday = app
      .post(
        &bob,
        &format!("/meetings/{nationwide}/restore"),
        json!({"occurrence": epiphany}),
      )
      .await;
    assert_eq!(
      not_a_holiday.status,
      StatusCode::CONFLICT,
      "{}",
      not_a_holiday.body
    );
    // Back to the instance's region: Alice's series follows at once.
    own_region(&app, &alice, None).await;
    assert_eq!(holidays_of(&app, &carol, &bavarian, 8).await, vec![0]);
    app.stop().await;
  }

  #[tokio::test]
  async fn the_own_region_is_one_of_the_table_and_not_for_guests() {
    let (app, _calendar) = app!();
    let alice = owner();
    instance_region(&app, "AT").await;
    let shown = app.get(&alice, "/me/holiday-region").await;
    assert_eq!(shown.status, StatusCode::OK, "{}", shown.body);
    assert_eq!(
      shown.body,
      json!({"instance_region": "AT", "has_instance_feed": false})
    );
    for refused in ["XX", "de-by", "DE-XX"] {
      let put = app
        .put(&alice, "/me/holiday-region", json!({"region": refused}))
        .await;
      assert_eq!(put.status, StatusCode::BAD_REQUEST, "{refused}: {}", put.body);
    }
    assert_eq!(own_region(&app, &alice, Some("CH-GE")).await["region"], "CH-GE");
    assert_eq!(
      app.get(&alice, "/me/holiday-region").await.body["region"],
      "CH-GE"
    );
    // Absent and empty both mean the instance's again.
    assert!(own_region(&app, &alice, Some("")).await.get("region").is_none());
    own_region(&app, &alice, Some("CH-GE")).await;
    let back = app.put(&alice, "/me/holiday-region", json!({})).await;
    assert!(back.body.get("region").is_none(), "{}", back.body);
    // The profile's update, which old apps send, leaves the region alone.
    own_region(&app, &alice, Some("DE-HH")).await;
    let profile = app.put(&alice, "/me/profile", json!({"title": "Engineer"})).await;
    assert_eq!(profile.status, StatusCode::OK, "{}", profile.body);
    assert_eq!(
      app.get(&alice, "/me/holiday-region").await.body["region"],
      "DE-HH"
    );
    let gina = guest("gina");
    assert_eq!(
      app.get(&gina, "/me/holiday-region").await.status,
      StatusCode::FORBIDDEN
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn one_occurrence_is_cancelled_and_restored_without_the_series() {
    let Some((app, calendar, mailer)) = start_with_mail().await else {
      return;
    };
    let alice = owner();
    let id = daily(
      &app,
      &alice,
      json!({"frequency": "daily", "interval": 1, "count": 5}),
    )
    .await;
    let second = STARTS_AT + DAY;
    let before = mailer.sent().len();

    let cancelled = app
      .delete(
        &alice,
        &format!("/meetings/{id}?scope=occurrence&occurrence={second}"),
      )
      .await;

    assert_eq!(cancelled.status, StatusCode::OK, "{}", cancelled.body);
    assert_eq!(cancelled.body["starts_at"], second);
    assert_eq!(cancelled.body["is_occurrence_cancelled"], true);
    let list = listed(&app, &alice, 10).await;
    assert_eq!(list.len(), 5, "the series goes on");
    assert_eq!(list[1], (second, "cancelled".to_owned(), true));
    assert!(
      list
        .iter()
        .enumerate()
        .all(|(i, entry)| i == 1 || entry.1 == "scheduled")
    );
    let _ = &calendar;
    let mails = &mailer.sent()[before..];
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].method, Method::Cancel);
    let mail_ics = unfolded(&mails[0].ics);
    assert!(mail_ics.contains("RECURRENCE-ID:20300102T090000Z"), "{mail_ics}");
    assert!(!mail_ics.contains("RRULE"));

    let again = app
      .delete(
        &alice,
        &format!("/meetings/{id}?scope=occurrence&occurrence={second}"),
      )
      .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    let off = app
      .delete(
        &alice,
        &format!("/meetings/{id}?scope=occurrence&occurrence={}", second + 1),
      )
      .await;
    assert_eq!(off.status, StatusCode::BAD_REQUEST);

    let restored = app
      .post(
        &alice,
        &format!("/meetings/{id}/restore"),
        json!({"occurrence": second}),
      )
      .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
    assert!(
      listed(&app, &alice, 10)
        .await
        .iter()
        .all(|entry| entry.1 == "scheduled")
    );
    assert!(!unfolded(&calendar.event(&id).unwrap()).contains("EXDATE"));
    app.stop().await;
  }

  #[tokio::test]
  async fn cancelling_the_following_occurrences_ends_the_series_before_them() {
    let (app, calendar) = app!();
    let alice = owner();
    let id = daily(
      &app,
      &alice,
      json!({"frequency": "daily", "interval": 1, "count": 10}),
    )
    .await;

    let ended = app
      .delete(
        &alice,
        &format!(
          "/meetings/{id}?scope=following&occurrence={}",
          STARTS_AT + 3 * DAY
        ),
      )
      .await;

    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    assert_eq!(ended.body["status"], "scheduled");
    assert!(ended.body["recurrence"]["count"].is_null());
    assert_eq!(listed(&app, &alice, 20).await.len(), 3);
    let ics = unfolded(&calendar.event(&id).unwrap());
    assert!(ics.contains("UNTIL=20300104T085959Z"), "{ics}");

    // From the first occurrence on, that is the whole series.
    let all = app
      .delete(
        &alice,
        &format!("/meetings/{id}?scope=following&occurrence={STARTS_AT}"),
      )
      .await;
    assert_eq!(all.body["status"], "cancelled", "{}", all.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn a_cancelled_series_is_listed_once_and_can_be_restored_or_removed() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let reply = app
      .post(
        &alice,
        "/meetings",
        json!({
          "title": "Standup", "starts_at": STARTS_AT, "ends_at": ENDS_AT,
          "invitees": [{"kind": "user", "user_id": bob_id}],
          "recurrence": {"frequency": "daily", "interval": 1},
        }),
      )
      .await;
    let (id, chat) = (
      reply.id(),
      reply.body["conversation_id"].as_str().unwrap().to_owned(),
    );

    app.delete(&alice, &format!("/meetings/{id}")).await;

    // Not a dead entry every day: once, at the occurrence that was next.
    assert_eq!(
      listed(&app, &bob, 10).await,
      vec![(STARTS_AT, "cancelled".to_owned(), false)]
    );
    let restored = app
      .post(&alice, &format!("/meetings/{id}/restore"), json!({}))
      .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
    assert_eq!(listed(&app, &bob, 10).await.len(), 10);
    assert!(calendar.event(&id).is_some(), "the event is back in the calendar");
    let conversation = app.get(&bob, &format!("/conversations/{chat}")).await;
    assert_eq!(conversation.body["is_archived"], false, "{}", conversation.body);
    assert_eq!(
      app
        .post(&alice, &format!("/meetings/{id}/hide"), json!({}))
        .await
        .status,
      StatusCode::CONFLICT,
      "only a cancelled meeting is removed"
    );

    app.delete(&alice, &format!("/meetings/{id}")).await;
    assert_eq!(
      app
        .post(&bob, &format!("/meetings/{id}/hide"), json!({}))
        .await
        .status,
      StatusCode::FORBIDDEN
    );
    let hidden = app.post(&alice, &format!("/meetings/{id}/hide"), json!({})).await;
    assert_eq!(hidden.status, StatusCode::NO_CONTENT, "{}", hidden.body);
    assert!(listed(&app, &alice, 10).await.is_empty());
    assert!(listed(&app, &bob, 10).await.is_empty());
    app.stop().await;
  }

  #[tokio::test]
  async fn a_work_day_series_skips_the_weekend() {
    let (app, calendar) = app!();
    let alice = owner();
    // 2030-01-01 is a Tuesday.
    let id = daily(
      &app,
      &alice,
      json!({"frequency": "daily", "interval": 1, "weekdays": ["mon", "tue", "wed", "thu", "fri"]}),
    )
    .await;

    let starts: Vec<i64> = listed(&app, &alice, 7)
      .await
      .iter()
      .map(|entry| entry.0)
      .collect();

    let days: Vec<i64> = starts.iter().map(|start| (start - STARTS_AT) / DAY).collect();
    assert_eq!(days, vec![0, 1, 2, 3, 6]);
    assert!(unfolded(&calendar.event(&id).unwrap()).contains("RRULE:FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR"));
    let monthly = app
      .post(
        &alice,
        "/meetings",
        json!({
          "title": "x", "starts_at": STARTS_AT, "ends_at": ENDS_AT,
          "recurrence": {"frequency": "monthly", "interval": 1, "weekdays": ["mon"]},
        }),
      )
      .await;
    assert_eq!(monthly.status, StatusCode::BAD_REQUEST);
    app.stop().await;
  }
}

mod answers {
  use super::*;

  #[tokio::test]
  async fn invitees_answer_and_the_organizer_sees_it() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let id = schedule(&app, &alice, json!([{"kind": "user", "user_id": bob_id}]))
      .await
      .id();

    let answer = app
      .put(
        &bob,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "declined"}),
      )
      .await;

    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
    let meeting = app.get(&alice, &format!("/meetings/{id}")).await;
    assert_eq!(meeting.body["attendees"][0]["rsvp"], "declined");
    // Answers reach the organizer through the meeting, not by mail (nothing is sent for one).
    assert_eq!(calendar.count(), 1);
    let bad = app
      .put(
        &bob,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "maybe-later"}),
      )
      .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn people_who_are_not_invitees_cannot_answer() {
    let (app, _) = app!();
    let alice = owner();
    let id = schedule(&app, &alice, json!([])).await.id();

    let organizer = app
      .put(
        &alice,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "accepted"}),
      )
      .await;
    let stranger = app
      .put(
        &member("eve"),
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "accepted"}),
      )
      .await;

    assert_eq!(
      organizer.status,
      StatusCode::FORBIDDEN,
      "the organizer is not an invitee"
    );
    assert_eq!(stranger.status, StatusCode::NOT_FOUND);
    app.stop().await;
  }
}

mod invitations {

  use super::*;

  macro_rules! mail_app {
    () => {
      match start_with_mail().await {
        Some(parts) => parts,
        None => return,
      }
    };
  }

  #[tokio::test]
  async fn invitees_get_an_imip_request_with_the_meeting_link() {
    let (app, _, mailer) = mail_app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;

    let reply = schedule(
      &app,
      &alice,
      json!([
        {"kind": "user", "user_id": bob_id},
        {"kind": "external", "email": "gus@example.org", "name": "Gus Guest"},
      ]),
    )
    .await;

    assert!(
      reply.body.get("undelivered_invitations").is_none(),
      "{}",
      reply.body
    );
    let id = reply.id();
    let sent = mailer.sent();
    assert_eq!(sent.len(), 2);
    let to_bob = sent.iter().find(|m| m.to_address == "bob@example.com").unwrap();
    let to_gus = sent.iter().find(|m| m.to_address == "gus@example.org").unwrap();
    for mail in &sent {
      assert_eq!(mail.method, Method::Request);
      assert_eq!(mail.subject, "Invitation: Sprint review");
      assert!(mail.text.contains("Organizer: alice"), "{}", mail.text);
      // In the organizer's zone (UTC for alice, who has none).
      assert!(
        mail.text.contains("Tuesday, 1 January 2030, 09:00–10:00 (UTC)"),
        "{}",
        mail.text
      );
      assert!(
        mail.ics.contains("METHOD:REQUEST") && mail.ics.contains(&format!("UID:{id}@chat.example.com"))
      );
    }
    // Everyone gets the meeting's one link (#987): members sign in on it, externals knock.
    let join = format!("Join meeting: {BASE_URL}/meeting/{}", link_token(&reply.body));
    for mail in [to_bob, to_gus] {
      assert!(mail.text.contains(&join), "{}", mail.text);
      assert!(!mail.text.contains("#invite="), "{}", mail.text);
    }
    app.stop().await;
  }

  async fn schedule_in(app: &TestApp, organizer: &TestUser, language: Option<&str>) -> Reply {
    let mut body = json!({
      "title": "Sprint review",
      "starts_at": STARTS_AT,
      "ends_at": ENDS_AT,
      "invitees": [{"kind": "external", "email": "gus@example.org"}],
    });
    if let Some(language) = language {
      body["language"] = json!(language);
    }
    app.post(organizer, "/meetings", body).await
  }

  #[tokio::test]
  async fn mails_go_out_in_the_organizers_language_and_later_mails_keep_it() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    let id = schedule_in(&app, &alice, Some("de")).await.id();
    assert_eq!(mailer.sent()[0].subject, "Einladung: Sprint review");

    app
      .patch(&alice, &format!("/meetings/{id}"), json!({"title": "Moved"}))
      .await;
    assert_eq!(
      mailer.sent()[1].subject,
      "Aktualisierte Einladung: Moved",
      "an update without a language keeps the stored one"
    );

    app
      .patch(&alice, &format!("/meetings/{id}"), json!({"language": "en"}))
      .await;
    assert_eq!(mailer.sent()[2].subject, "Updated invitation: Moved");
    app.stop().await;
  }

  #[tokio::test]
  async fn no_language_and_an_unknown_one_give_english() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    schedule_in(&app, &alice, None).await;
    schedule_in(&app, &alice, Some("fr")).await;
    let subjects: Vec<String> = mailer.sent().iter().map(|mail| mail.subject.clone()).collect();
    assert_eq!(
      subjects,
      ["Invitation: Sprint review", "Invitation: Sprint review"]
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn updates_additions_removals_and_cancellation_send_the_matching_mail() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    let id = schedule(
      &app,
      &alice,
      json!([
        {"kind": "external", "email": "keep@example.org"},
        {"kind": "external", "email": "drop@example.org"},
      ]),
    )
    .await
    .id();
    let before = mailer.sent().len();

    app
      .patch(
        &alice,
        &format!("/meetings/{id}"),
        json!({
          "title": "Moved",
          "invitees": [
            {"kind": "external", "email": "keep@example.org"},
            {"kind": "external", "email": "new@example.org"},
          ],
        }),
      )
      .await;

    let sent = mailer.sent();
    let after: Vec<_> = sent[before..].iter().collect();
    let find = |address: &str| after.iter().find(|m| m.to_address == address).unwrap();
    assert_eq!(after.len(), 3);
    assert_eq!(
      (
        find("keep@example.org").method,
        find("keep@example.org").subject.as_str()
      ),
      (Method::Request, "Updated invitation: Moved")
    );
    assert_eq!(
      (
        find("new@example.org").method,
        find("new@example.org").subject.as_str()
      ),
      (Method::Request, "Invitation: Moved")
    );
    assert_eq!(
      (
        find("drop@example.org").method,
        find("drop@example.org").subject.as_str()
      ),
      (Method::Cancel, "Cancelled: Moved")
    );
    assert!(
      find("drop@example.org").ics.contains("STATUS:CANCELLED")
        && find("keep@example.org").ics.contains("SEQUENCE:1")
    );
    // The same person keeps the same link across updates.
    let link = |mail: &teamcraft_server::meetings::mailer::OutgoingMail| {
      mail
        .text
        .lines()
        .find_map(|line| line.strip_prefix("Join meeting: "))
        .map(str::to_owned)
    };
    let first_link = sent[..before]
      .iter()
      .find(|m| m.to_address == "keep@example.org")
      .and_then(link);
    assert!(first_link.is_some(), "the invitation names the link");
    assert_eq!(first_link, link(find("keep@example.org")));

    let before_cancel = mailer.sent().len();
    app.delete(&alice, &format!("/meetings/{id}")).await;
    let cancelled = &mailer.sent()[before_cancel..];
    assert_eq!(cancelled.len(), 2);
    assert!(
      cancelled
        .iter()
        .all(|m| m.method == Method::Cancel && m.ics.contains("METHOD:CANCEL"))
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn refused_addresses_are_reported_but_do_not_fail_the_meeting() {
    let (app, _, mailer) = mail_app!();
    mailer.refuse("down@example.org");

    let reply = schedule(
      &app,
      &owner(),
      json!([{"kind": "external", "email": "down@example.org"}, {"kind": "external", "email": "up@example.org"}]),
    )
    .await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.body["undelivered_invitations"], json!(["down@example.org"]));
    assert_eq!(mailer.sent().len(), 1);
    app.stop().await;
  }

  #[tokio::test]
  async fn instant_meetings_send_no_mail() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    app.post(&alice, "/meetings/instant", json!({})).await;
    assert!(mailer.sent().is_empty());
    app.stop().await;
  }

  #[tokio::test]
  async fn the_mail_has_an_html_body_and_a_zoned_calendar_object_from_the_shared_builder() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    let reply = schedule(
      &app,
      &alice,
      json!([{"kind": "external", "email": "gus@example.org"}]),
    )
    .await;
    let mail = mailer.sent().pop().unwrap();
    let join = format!("{BASE_URL}/meeting/{}", link_token(&reply.body));
    let html = mail.maybe_html.as_deref().expect("an html body");
    assert!(html.contains(&format!("href=\"{join}")), "{html}");
    assert!(html.contains("Demo and planning"));
    assert!(mail.text.contains("Demo and planning\n\n____"), "{}", mail.text);
    assert!(
      mail.text.contains(&format!("meeting\nJoin meeting: {join}")),
      "{}",
      mail.text
    );
    let ics = unfolded(&mail.ics);
    assert!(
      ics.contains("\r\nX-TEAMCRAFT-MEETING-URL:") && ics.contains("\r\nX-ALT-DESC;FMTTYPE=text/html:")
    );
    assert!(
      ics.contains("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:gus@example.org"),
      "{ics}"
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn invitees_the_organizer_mails_get_nothing_from_the_server() {
    let (app, _, mailer) = mail_app!();
    let alice = owner();
    let invitees = json!([
      {"kind": "external", "email": "own@example.org", "sent_by_organizer": true},
      {"kind": "external", "email": "server@example.org"},
    ]);
    let reply = schedule(&app, &alice, invitees.clone()).await;
    let id = reply.id();
    let mailed = |from: usize| -> Vec<String> {
      mailer.sent()[from..]
        .iter()
        .map(|mail| mail.to_address.clone())
        .collect()
    };
    assert_eq!(mailed(0), vec!["server@example.org".to_owned()]);
    let own = reply.body["attendees"]
      .as_array()
      .unwrap()
      .iter()
      .find(|attendee| attendee["email"] == "own@example.org")
      .unwrap();
    assert_eq!(own["sent_by_organizer"], json!(true));

    // A resent list without the mark keeps it: the update goes to the other invitee only.
    let before = mailer.sent().len();
    let plain = json!([
      {"kind": "external", "email": "own@example.org"},
      {"kind": "external", "email": "server@example.org"},
    ]);
    let changed = app
      .patch(
        &alice,
        &format!("/meetings/{id}"),
        json!({"title": "Moved", "invitees": plain}),
      )
      .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(mailed(before), vec!["server@example.org".to_owned()]);

    let before = mailer.sent().len();
    app.delete(&alice, &format!("/meetings/{id}")).await;
    assert_eq!(mailed(before), vec!["server@example.org".to_owned()]);
    app.stop().await;
  }

  #[tokio::test]
  async fn the_organizer_marks_invitations_sent_and_reads_what_an_own_invitation_needs() {
    let (app, _, mailer) = mail_app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let id = schedule(
      &app,
      &alice,
      json!([
        {"kind": "user", "user_id": bob_id},
        {"kind": "external", "email": "gus@example.org", "name": "Gus"},
      ]),
    )
    .await
    .id();
    let path = format!("/meetings/{id}/invitations/sent");

    let refused = app
      .post(&bob, &path, json!({"emails": ["gus@example.org"]}))
      .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let unknown = app
      .post(&alice, &path, json!({"emails": ["nobody@example.org"]}))
      .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    let member_address = app
      .post(&alice, &path, json!({"emails": ["bob@example.com"]}))
      .await;
    assert_eq!(member_address.status, StatusCode::BAD_REQUEST);
    assert_eq!(
      app.post(&alice, &path, json!({"emails": []})).await.status,
      StatusCode::BAD_REQUEST
    );
    let marked = app
      .post(&alice, &path, json!({"emails": ["Gus@Example.org"]}))
      .await;
    assert_eq!(marked.status, StatusCode::OK, "{}", marked.body);
    assert!(
      marked.body["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .any(
          |attendee| attendee["email"] == "gus@example.org" && attendee["sent_by_organizer"] == json!(true)
        )
    );

    let invitation = app.get(&alice, &format!("/meetings/{id}/invitation")).await;
    assert_eq!(invitation.status, StatusCode::OK, "{}", invitation.body);
    assert_eq!(invitation.body["uid"], json!(format!("{id}@chat.example.com")));
    assert_eq!(invitation.body["sequence"], json!(0));
    assert_eq!(invitation.body["organizer_email"], json!("alice@example.com"));
    assert_eq!(invitation.body["time_zone"], json!("UTC"));
    assert!(
      invitation.body["brand_name"]
        .as_str()
        .is_some_and(|name| !name.is_empty())
    );
    assert_eq!(
      app.get(&bob, &format!("/meetings/{id}/invitation")).await.status,
      StatusCode::FORBIDDEN
    );

    let before = mailer.sent().len();
    app
      .patch(&alice, &format!("/meetings/{id}"), json!({"title": "Moved"}))
      .await;
    let updated: Vec<String> = mailer.sent()[before..]
      .iter()
      .map(|mail| mail.to_address.clone())
      .collect();
    assert_eq!(updated, vec!["bob@example.com".to_owned()]);
    let invitation = app.get(&alice, &format!("/meetings/{id}/invitation")).await;
    assert_eq!(invitation.body["sequence"], json!(1));
    app.stop().await;
  }
}

mod email_replies {
  use super::*;

  fn reply_for(uid: &str, attendee: &str, status: &str) -> String {
    format!(
      "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
       ATTENDEE;PARTSTAT={status};CN=Someone:mailto:{attendee}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
  }

  /// A reply as the inbox handler would forward it: the sender is the attendee of the reply.
  async fn post_reply(app: &TestApp, maybe_token: Option<&str>, body: String) -> (StatusCode, Value) {
    let sender = body
      .split("mailto:")
      .nth(1)
      .and_then(|rest| rest.split(['\r', '\n']).next())
      .unwrap_or("nobody@example.org")
      .to_owned();
    post_reply_from(app, maybe_token, &sender, body).await
  }

  async fn post_reply_from(
    app: &TestApp,
    maybe_token: Option<&str>,
    sender: &str,
    body: String,
  ) -> (StatusCode, Value) {
    let mut request = app
      .http
      .post(format!("{}/api/internal/v1/meetings/replies", app.base_url))
      .header("content-type", "text/calendar")
      .header("x-envelope-sender", sender)
      .body(body);
    if let Some(token) = maybe_token {
      request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    (status, response.json().await.unwrap_or(Value::Null))
  }

  #[tokio::test]
  async fn only_the_attendee_can_answer_for_themselves_and_only_for_themselves() {
    let (app, _) = app!();
    let alice = owner();
    let id = schedule(
      &app,
      &alice,
      json!([{"kind": "external", "email": "gus@example.org"}, {"kind": "external", "email": "hana@example.org"}]),
    )
    .await
    .id();
    let uid = format!("{id}@chat.example.com");
    let reply = reply_for(&uid, "gus@example.org", "DECLINED");

    // Mail from somebody else, or without a sender, changes nothing.
    let (status, _) = post_reply_from(&app, Some(INBOX_TOKEN), "mallory@example.org", reply.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let response = app
      .http
      .post(format!("{}/api/internal/v1/meetings/replies", app.base_url))
      .bearer_auth(INBOX_TOKEN)
      .header("content-type", "text/calendar")
      .body(reply.clone())
      .send()
      .await
      .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A reply with two attendees is refused whoever sends it.
    let two = reply.replace(
      "END:VEVENT",
      "ATTENDEE;PARTSTAT=DECLINED:mailto:hana@example.org\r\nEND:VEVENT",
    );
    assert_eq!(
      post_reply_from(&app, Some(INBOX_TOKEN), "gus@example.org", two)
        .await
        .0,
      StatusCode::BAD_REQUEST
    );
    let meeting = app.get(&alice, &format!("/meetings/{id}")).await;
    assert!(
      meeting.body["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["rsvp"] != "declined")
    );

    // The sender may be written as a header value with a display name.
    let (status, body) = post_reply_from(&app, Some(INBOX_TOKEN), "Gus Guest <Gus@Example.org>", reply).await;
    assert_eq!((status, body["applied"].as_u64()), (StatusCode::OK, Some(1)));
    app.stop().await;
  }

  #[tokio::test]
  async fn a_reply_by_e_mail_sets_the_answer_of_an_external_invitee() {
    let (app, calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let bob_id = user_id(&app, &bob).await;
    let reply = schedule(
      &app,
      &alice,
      json!([{"kind": "external", "email": "gus@example.org"}, {"kind": "user", "user_id": bob_id}]),
    )
    .await;
    let id = reply.id();
    let uid = format!("{id}@chat.example.com");
    let mut alice_socket = ws::connect(&app, &alice, &register_device(&app, &alice).await).await;
    ws::events(&mut alice_socket, Duration::from_millis(300)).await;

    let (status, body) = post_reply(
      &app,
      Some(INBOX_TOKEN),
      reply_for(&uid, "Gus@Example.org", "ACCEPTED"),
    )
    .await;

    assert_eq!((status, body["applied"].as_u64()), (StatusCode::OK, Some(1)));
    let meeting = app.get(&alice, &format!("/meetings/{id}")).await;
    let gus = meeting.body["attendees"]
      .as_array()
      .unwrap()
      .iter()
      .find(|a| a["email"] == "gus@example.org")
      .unwrap()
      .clone();
    assert_eq!(gus["rsvp"], "accepted");
    let _ = &calendar;
    assert_eq!(
      meeting_updates(&ws::events(&mut alice_socket, Duration::from_millis(500)).await),
      std::slice::from_ref(&id)
    );

    // A later reply replaces the answer.
    let (_, declined) = post_reply(
      &app,
      Some(INBOX_TOKEN),
      reply_for(&uid, "gus@example.org", "DECLINED"),
    )
    .await;
    assert_eq!(declined["applied"], 1);
    app.stop().await;
  }

  #[tokio::test]
  async fn unknown_meetings_and_people_are_ignored_and_malformed_replies_rejected() {
    let (app, _) = app!();
    let id = schedule(
      &app,
      &owner(),
      json!([{"kind": "external", "email": "gus@example.org"}]),
    )
    .await
    .id();
    let uid = format!("{id}@chat.example.com");

    let unknown_meeting = post_reply(
      &app,
      Some(INBOX_TOKEN),
      reply_for("1@chat.example.com", "gus@example.org", "ACCEPTED"),
    )
    .await;
    let unknown_person = post_reply(
      &app,
      Some(INBOX_TOKEN),
      reply_for(&uid, "stranger@example.org", "ACCEPTED"),
    )
    .await;
    let garbage = post_reply(&app, Some(INBOX_TOKEN), "hello".into()).await;
    let request = post_reply(
      &app,
      Some(INBOX_TOKEN),
      reply_for(&uid, "gus@example.org", "ACCEPTED").replace("REPLY", "REQUEST"),
    )
    .await;

    assert_eq!(
      (unknown_meeting.0, unknown_meeting.1["applied"].as_u64()),
      (StatusCode::OK, Some(0))
    );
    assert_eq!(
      (unknown_person.0, unknown_person.1["applied"].as_u64()),
      (StatusCode::OK, Some(0))
    );
    assert_eq!(garbage.0, StatusCode::BAD_REQUEST);
    assert_eq!(request.0, StatusCode::BAD_REQUEST);
    app.stop().await;
  }

  #[tokio::test]
  async fn the_endpoint_needs_the_inbox_token() {
    let (app, _) = app!();
    let body = reply_for("1@chat.example.com", "gus@example.org", "ACCEPTED");

    let missing = post_reply(&app, None, body.clone()).await;
    let wrong = post_reply(&app, Some("wrong"), body).await;

    assert_eq!(
      (missing.0, wrong.0),
      (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED)
    );
    app.stop().await;
  }
}

mod instant {
  use super::*;

  /// #954: a meeting is listed in the space it was started in; only a member can put it there.
  #[tokio::test]
  async fn a_meeting_belongs_to_a_space_of_its_organizer_only() {
    let (app, _calendar) = app!();
    let (alice, bob) = (owner(), member("bob"));
    let space = create_space(&app, &alice, "Project A", "invite_only").await;

    let of_alice = app
      .post(&alice, "/meetings/instant", json!({"space_id": space}))
      .await;
    assert_eq!(of_alice.status, StatusCode::CREATED, "{}", of_alice.body);
    assert_eq!(of_alice.body["space_id"], space.as_str());

    // Somebody outside the space gets a meeting of no space, and no hint about the ID.
    let of_bob = app
      .post(&bob, "/meetings/instant", json!({"space_id": space}))
      .await;
    assert_eq!(of_bob.status, StatusCode::CREATED, "{}", of_bob.body);
    assert!(of_bob.body.get("space_id").is_none());

    let without = app.post(&alice, "/meetings/instant", json!({})).await;
    assert!(without.body.get("space_id").is_none());

    let scheduled = app
      .post(
        &alice,
        "/meetings",
        json!({"title": "Sync", "starts_at": STARTS_AT, "ends_at": ENDS_AT, "space_id": space}),
      )
      .await;
    assert_eq!(scheduled.status, StatusCode::CREATED, "{}", scheduled.body);
    assert_eq!(scheduled.body["space_id"], space.as_str());
    let id = scheduled.body["id"].as_str().unwrap();
    let again = app.get(&alice, &format!("/meetings/{id}")).await;
    assert_eq!(again.body["space_id"], space.as_str());
  }

  #[tokio::test]
  async fn meet_now_starts_immediately_without_calendar_entry() {
    let (app, calendar) = app!();
    let alice = owner();

    let reply = app.post(&alice, "/meetings/instant", json!({})).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.body["kind"], "instant");
    assert_eq!(reply.body["title"], "Instant meeting");
    assert!(reply.body["join_url"].as_str().unwrap().starts_with(BASE_URL));
    assert!(calendar.count() == 0);
    let starts = reply.body["starts_at"].as_i64().unwrap();
    let ends = reply.body["ends_at"].as_i64().unwrap();
    assert!(ends - starts >= 3_600_000);
    let named = app
      .post(&alice, "/meetings/instant", json!({"title": "Quick sync"}))
      .await;
    assert_eq!(named.body["title"], "Quick sync");
    app.stop().await;
  }
}

mod retried_creation {
  use super::*;

  const KEY: &str = "ffeeddccbbaa99887766554433221100";

  #[tokio::test]
  async fn a_repeated_meeting_request_creates_one_meeting_and_one_invitation() {
    let (app, calendar) = app!();
    let alice = owner();
    let body = json!({
      "title": "Retried", "starts_at": 4_102_444_800_000_i64, "ends_at": 4_102_448_400_000_i64,
      "idempotency_key": KEY,
    });

    let first = app.post(&alice, "/meetings", body.clone()).await;
    let second = app.post(&alice, "/meetings", body).await;

    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    assert_eq!(first.body["id"], second.body["id"]);
    let _ = &calendar;
    let meetings: i64 = sqlx::query_scalar("SELECT count(*) FROM meetings")
      .fetch_one(app.sql_pool())
      .await
      .unwrap();
    assert_eq!(meetings, 1);
    app.stop().await;
  }

  #[tokio::test]
  async fn a_repeated_meet_now_request_returns_the_same_meeting() {
    let (app, _calendar) = app!();
    let alice = owner();
    let body = json!({"idempotency_key": KEY});

    let first = app.post(&alice, "/meetings/instant", body.clone()).await;
    let second = app.post(&alice, "/meetings/instant", body).await;

    assert_eq!(first.body["id"], second.body["id"]);
    app.stop().await;
  }
}

/// The token of a meeting response's `join_url` (`<base>/meeting/<token>#v=<fingerprint>`).
fn link_token(meeting: &Value) -> String {
  let url = meeting["join_url"].as_str().expect("a join link");
  let rest = url
    .strip_prefix(&format!("{BASE_URL}/meeting/"))
    .unwrap_or_else(|| panic!("a meeting link on the base: {url}"));
  rest.split('#').next().unwrap_or_default().to_owned()
}

fn meeting_updates(events: &[teamcraft_proto::GatewayEvent]) -> Vec<String> {
  events
    .iter()
    .map(|event| serde_json::to_value(event).unwrap())
    .filter(|json| json["type"] == "meeting_update")
    .map(|json| json["meeting_id"].as_str().unwrap().to_owned())
    .collect()
}
