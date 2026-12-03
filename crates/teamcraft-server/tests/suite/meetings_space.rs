//! Meetings as calendar events (docs/calendar.md §6, #2552): "Everyone in Space A" as an invitee,
//! resolved to the space's members who aren't guests at each meeting; quiet invitations; answers of
//! space members; moving one occurrence of a series.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::Arc;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_proto::{MeetingId, UserId};
use teamcraft_server::config::{MailTexts, MeetingsConfig};
use teamcraft_server::testing::{FakeMailer, Reply, TestApp, TestUser};

/// 2030-01-01 09:00 UTC and one hour later.
const STARTS_AT: i64 = 1_893_488_400_000;
const ENDS_AT: i64 = STARTS_AT + 3_600_000;
const DAY: i64 = 86_400_000;

/// Owner alice made the space; carol is a member, gina a guest of it; eve is a member of the
/// instance outside the space.
struct Scene {
  app: TestApp,
  mailer: Arc<FakeMailer>,
  space: String,
  alice: TestUser,
  carol: TestUser,
  gina: TestUser,
  eve: TestUser,
}

async fn scene() -> Option<Scene> {
  let mailer = Arc::new(FakeMailer::default());
  let app = TestApp::start_with_meetings(&config(), mailer.clone()).await?;
  let (alice, carol, gina, eve) = (owner(), member("carol"), member("gina"), member("eve"));
  user_id(&app, &alice).await;
  user_id(&app, &eve).await;
  let space = create_space(&app, &alice, "Team", "invite_only").await;
  let carol_id = user_id(&app, &carol).await;
  let gina_id = user_id(&app, &gina).await;
  add_space_member(&app, &alice, &space, &carol_id, "member").await;
  add_space_member(&app, &alice, &space, &gina_id, "guest").await;
  Some(Scene {
    app,
    mailer,
    space,
    alice,
    carol,
    gina,
    eve,
  })
}

macro_rules! scene {
  () => {
    match scene().await {
      Some(scene) => scene,
      None => return,
    }
  };
}

fn config() -> MeetingsConfig {
  MeetingsConfig {
    public_base_url: "https://chat.example.com".into(),
    organizer_fallback_address: "meetings@example.com".into(),
    maybe_legacy_caldav: None,
    max_invitees: 20,
    guest_token_secret: "0123456789abcdef0123456789abcdef".to_owned().into(),
    guest_grace_secs: 7200,
    max_shared_link_guests: 5,
    start_ring_lead_secs: 3600,
    maybe_inbox_token: None,
    smtp: None,
    mail_texts: MailTexts::default(),
  }
}

impl Scene {
  async fn schedule(&self, organizer: &TestUser, invitees: Value, recurrence: Value) -> Reply {
    let mut body = json!({
      "title": "All hands", "starts_at": STARTS_AT, "ends_at": ENDS_AT, "invitees": invitees,
    });
    if !recurrence.is_null() {
      body["recurrence"] = recurrence;
    }
    self.app.post(organizer, "/meetings", body).await
  }

  fn everyone(&self) -> Value {
    json!([{"kind": "space_members", "space_id": self.space}])
  }

  /// The IDs of the meetings `user` sees listed.
  async fn listed(&self, user: &TestUser) -> Vec<String> {
    let path = format!("/meetings?from={}&to={}", STARTS_AT - 1, STARTS_AT + 3 * DAY);
    let reply = self.app.get(user, &path).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    reply.body["meetings"]
      .as_array()
      .unwrap()
      .iter()
      .map(|meeting| meeting["id"].as_str().unwrap().to_owned())
      .collect()
  }

  async fn notice_recipients(&self, meeting: &str) -> Vec<UserId> {
    let id: MeetingId = meeting.parse().unwrap();
    let mut users: Vec<UserId> = self
      .app
      .state
      .database
      .meeting_notice_recipients(id)
      .await
      .unwrap()
      .into_iter()
      .map(|recipient| recipient.user)
      .collect();
    users.sort_unstable();
    users
  }

  async fn id_of(&self, user: &TestUser) -> UserId {
    user_id(&self.app, user).await.parse().unwrap()
  }

  async fn set_notification(&self, user: &TestUser, key: &str, value: Value) {
    let mut settings = self.app.get(user, "/me/notification-settings").await.body;
    settings[key] = value;
    let reply = self.app.put(user, "/me/notification-settings", settings).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  }

  fn mails_to(&self, address: &str) -> usize {
    self
      .mailer
      .sent()
      .iter()
      .filter(|mail| mail.to_address == address)
      .count()
  }
}

mod space_members {
  use super::*;

  #[tokio::test]
  async fn members_see_it_guests_and_outsiders_dont_and_joiners_and_leavers_follow() {
    let scene = scene!();
    let reply = scene.schedule(&scene.alice, scene.everyone(), Value::Null).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let id = reply.body["id"].as_str().unwrap().to_owned();
    assert_eq!(reply.body["invited_space_id"], scene.space.as_str());
    assert_eq!(reply.body["space_answers"]["members"], 2, "{}", reply.body);

    // Its chat is the space's members group.
    let group = scene
      .app
      .put(
        &scene.carol,
        &format!("/spaces/{}/members-group", scene.space),
        json!({}),
      )
      .await;
    assert_eq!(reply.body["conversation_id"], group.body["conversation_id"]);

    assert!(scene.listed(&scene.carol).await.contains(&id));
    assert!(!scene.listed(&scene.gina).await.contains(&id), "never a guest");
    assert!(!scene.listed(&scene.eve).await.contains(&id));
    let (alice, carol) = (scene.id_of(&scene.alice).await, scene.id_of(&scene.carol).await);
    let mut expected = vec![alice, carol];
    expected.sort_unstable();
    assert_eq!(scene.notice_recipients(&id).await, expected);

    // A joiner gets the meeting; a member made a guest drops out.
    let eve_id = user_id(&scene.app, &scene.eve).await;
    add_space_member(&scene.app, &scene.alice, &scene.space, &eve_id, "member").await;
    assert!(scene.listed(&scene.eve).await.contains(&id));
    let demoted = scene
      .app
      .patch(
        &scene.alice,
        &format!("/spaces/{}/members/{}", scene.space, carol),
        json!({"role": "guest"}),
      )
      .await;
    assert!(demoted.status.is_success(), "{}", demoted.body);
    assert!(!scene.listed(&scene.carol).await.contains(&id));
    assert!(!scene.notice_recipients(&id).await.contains(&carol));
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn only_a_member_who_isnt_a_guest_invites_the_whole_space() {
    let scene = scene!();
    let outsider = scene.schedule(&scene.eve, scene.everyone(), Value::Null).await;
    assert_eq!(outsider.status, StatusCode::FORBIDDEN, "{}", outsider.body);
    let space_guest = scene.schedule(&scene.gina, scene.everyone(), Value::Null).await;
    assert_eq!(space_guest.status, StatusCode::FORBIDDEN, "{}", space_guest.body);
    assert!(
      scene.listed(&scene.carol).await.is_empty(),
      "nothing was scheduled"
    );
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn beside_the_space_only_its_members_and_one_space() {
    let scene = scene!();
    let eve_id = user_id(&scene.app, &scene.eve).await;
    let carol_id = user_id(&scene.app, &scene.carol).await;
    let space = scene.space.clone();
    for (what, invitees) in [
      (
        "an outsider",
        json!([{"kind": "space_members", "space_id": space}, {"kind": "user", "user_id": eve_id}]),
      ),
      (
        "an address",
        json!([{"kind": "space_members", "space_id": space}, {"kind": "external", "email": "x@example.org"}]),
      ),
      ("an unknown kind", json!([{"kind": "robot"}])),
    ] {
      let reply = scene.schedule(&scene.alice, invitees, Value::Null).await;
      assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{what}: {}", reply.body);
    }
    let other = create_space(&scene.app, &scene.alice, "Other", "invite_only").await;
    let two = scene
      .schedule(
        &scene.alice,
        json!([{"kind": "space_members", "space_id": space}, {"kind": "space_members", "space_id": other}]),
        Value::Null,
      )
      .await;
    assert_eq!(two.status, StatusCode::BAD_REQUEST, "{}", two.body);
    // A member by name next to the space is fine.
    let named = scene
      .schedule(
        &scene.alice,
        json!([{"kind": "space_members", "space_id": space}, {"kind": "user", "user_id": carol_id}]),
        Value::Null,
      )
      .await;
    assert_eq!(named.status, StatusCode::CREATED, "{}", named.body);
    // The space is fixed once scheduled; a meeting of people doesn't become a space's.
    let id = named.body["id"].as_str().unwrap();
    let change = scene
      .app
      .patch(
        &scene.alice,
        &format!("/meetings/{id}"),
        json!({"invitees": [{"kind": "user", "user_id": carol_id}]}),
      )
      .await;
    assert_eq!(change.status, StatusCode::BAD_REQUEST, "{}", change.body);
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn invitations_stay_quiet_unless_a_member_asks_for_them() {
    let scene = scene!();
    let created = scene.schedule(&scene.alice, scene.everyone(), Value::Null).await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(scene.mails_to("carol@example.com"), 0, "no mail by default");

    scene
      .set_notification(&scene.carol, "space_meeting_notifies", json!(true))
      .await;
    assert_eq!(
      scene
        .app
        .get(&scene.carol, "/me/notification-settings")
        .await
        .body["space_meeting_notifies"],
      true
    );
    // The next day: space-wide meetings of one space don't overlap.
    let again = scene
      .app
      .post(
        &scene.alice,
        "/meetings",
        json!({"title": "All hands", "starts_at": STARTS_AT + DAY, "ends_at": ENDS_AT + DAY, "invitees": scene.everyone()}),
      )
      .await;
    assert_eq!(again.status, StatusCode::CREATED, "{}", again.body);
    assert_eq!(scene.mails_to("carol@example.com"), 1);
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn members_answer_the_organizer_counts_and_decliners_get_no_notices() {
    let scene = scene!();
    let created = scene.schedule(&scene.alice, scene.everyone(), Value::Null).await;
    let id = created.body["id"].as_str().unwrap().to_owned();

    let answer = scene
      .app
      .put(
        &scene.carol,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "declined"}),
      )
      .await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
    let meeting = scene.app.get(&scene.alice, &format!("/meetings/{id}")).await;
    assert_eq!(meeting.body["space_answers"]["declined"], 1, "{}", meeting.body);
    let carol = scene.id_of(&scene.carol).await;
    assert!(
      meeting.body["attendees"]
        .as_array()
        .unwrap()
        .iter()
        .any(|attendee| attendee["user_id"] == carol.to_string().as_str() && attendee["rsvp"] == "declined")
    );
    assert!(!scene.notice_recipients(&id).await.contains(&carol));
    // A guest of the space can't answer.
    let guest = scene
      .app
      .put(
        &scene.gina,
        &format!("/meetings/{id}/rsvp"),
        json!({"status": "accepted"}),
      )
      .await;
    assert!(guest.status.is_client_error(), "{}", guest.body);
    scene.app.stop().await;
  }
}

mod overlaps {
  use super::*;

  /// docs/calendar.md §6.5: space-wide meetings of one space share the members group's one call,
  /// so two at the same time are refused when scheduled, changed or moved.
  #[tokio::test]
  async fn space_wide_meetings_of_a_space_never_overlap() {
    let scene = scene!();
    let first = scene.schedule(&scene.alice, scene.everyone(), Value::Null).await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    let first_id = first.body["id"].as_str().unwrap().to_owned();

    let same_time = scene.schedule(&scene.carol, scene.everyone(), Value::Null).await;
    assert_eq!(same_time.status, StatusCode::CONFLICT, "{}", same_time.body);
    // Right after it is fine; so is a meeting of people at the same time.
    let after = scene
      .app
      .post(
        &scene.carol,
        "/meetings",
        json!({"title": "Retro", "starts_at": ENDS_AT, "ends_at": ENDS_AT + 3_600_000, "invitees": scene.everyone()}),
      )
      .await;
    assert_eq!(after.status, StatusCode::CREATED, "{}", after.body);
    let after_id = after.body["id"].as_str().unwrap().to_owned();
    let people = scene.schedule(&scene.carol, json!([]), Value::Null).await;
    assert_eq!(people.status, StatusCode::CREATED, "{}", people.body);

    // A daily series starting a day earlier reaches the first meeting's time.
    let series = scene
      .app
      .post(
        &scene.alice,
        "/meetings",
        json!({
          "title": "Standup", "starts_at": STARTS_AT - DAY, "ends_at": ENDS_AT - DAY,
          "invitees": scene.everyone(),
          "recurrence": {"frequency": "daily", "interval": 1, "count": 3},
        }),
      )
      .await;
    assert_eq!(series.status, StatusCode::CONFLICT, "{}", series.body);

    // Moving the later one onto the first is refused; a retry of a create isn't refused.
    let moved = scene
      .app
      .patch(
        &scene.carol,
        &format!("/meetings/{after_id}"),
        json!({"starts_at": STARTS_AT + 1_800_000, "ends_at": ENDS_AT + 1_800_000}),
      )
      .await;
    assert_eq!(moved.status, StatusCode::CONFLICT, "{}", moved.body);
    let key = "0123456789abcdef0123456789abcdef";
    let body = json!({
      "title": "Planning", "starts_at": STARTS_AT + 2 * DAY, "ends_at": ENDS_AT + 2 * DAY,
      "invitees": scene.everyone(), "idempotency_key": key,
    });
    let made = scene.app.post(&scene.alice, "/meetings", body.clone()).await;
    let again = scene.app.post(&scene.alice, "/meetings", body).await;
    assert!(made.status.is_success(), "{}", made.body);
    assert!(again.status.is_success(), "{}", again.body);
    assert_eq!(made.body["id"], again.body["id"]);
    // Cancelled, the first one leaves the time free.
    let cancel = scene
      .app
      .delete(&scene.alice, &format!("/meetings/{first_id}"))
      .await;
    assert_eq!(cancel.status, StatusCode::OK, "{}", cancel.body);
    let now_free = scene.schedule(&scene.carol, scene.everyone(), Value::Null).await;
    assert_eq!(now_free.status, StatusCode::CREATED, "{}", now_free.body);
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn a_moved_occurrence_may_not_land_on_another_space_wide_meeting() {
    let scene = scene!();
    let series = scene
      .schedule(
        &scene.alice,
        scene.everyone(),
        json!({"frequency": "daily", "interval": 1, "count": 3}),
      )
      .await;
    assert_eq!(series.status, StatusCode::CREATED, "{}", series.body);
    let id = series.body["id"].as_str().unwrap().to_owned();
    let evening = STARTS_AT + DAY + 8 * 3_600_000;
    let other = scene
      .app
      .post(
        &scene.carol,
        "/meetings",
        json!({"title": "Party", "starts_at": evening, "ends_at": evening + 3_600_000, "invitees": scene.everyone()}),
      )
      .await;
    assert_eq!(other.status, StatusCode::CREATED, "{}", other.body);
    let second = STARTS_AT + DAY;
    let onto = scene
      .app
      .put(
        &scene.alice,
        &format!("/meetings/{id}/occurrences/{second}"),
        json!({"starts_at": evening, "ends_at": evening + 1_800_000}),
      )
      .await;
    assert_eq!(onto.status, StatusCode::CONFLICT, "{}", onto.body);
    scene.app.stop().await;
  }
}

mod moved_occurrences {
  use super::*;

  #[tokio::test]
  async fn one_occurrence_moves_and_comes_back() {
    let scene = scene!();
    let created = scene
      .schedule(
        &scene.alice,
        json!([{"kind": "external", "email": "gus@example.org"}]),
        json!({"frequency": "daily", "interval": 1, "count": 3}),
      )
      .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let second = STARTS_AT + DAY;
    let before = scene.mailer.sent().len();

    let moved = scene
      .app
      .put(
        &scene.alice,
        &format!("/meetings/{id}/occurrences/{second}"),
        json!({"starts_at": second + 7_200_000, "ends_at": second + 9_000_000}),
      )
      .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(moved.body["occurrence_of"], second);
    let listed = listed_times(&scene, &id).await;
    assert_eq!(
      listed,
      vec![
        (STARTS_AT, None),
        (second + 7_200_000, Some(second)),
        (STARTS_AT + 2 * DAY, None)
      ]
    );
    let mails = &scene.mailer.sent()[before..];
    assert_eq!(mails.len(), 1);
    assert!(
      mails[0].ics.contains("RECURRENCE-ID:20300102T090000Z"),
      "{}",
      mails[0].ics
    );
    assert!(mails[0].ics.contains("DTSTART:20300102T110000Z"));

    // Only the organizer moves, only real occurrences.
    let off = scene
      .app
      .put(
        &scene.alice,
        &format!("/meetings/{id}/occurrences/{}", second + 1),
        json!({"starts_at": second, "ends_at": second + 1}),
      )
      .await;
    assert_eq!(off.status, StatusCode::BAD_REQUEST, "{}", off.body);

    let restored = scene
      .app
      .post(
        &scene.alice,
        &format!("/meetings/{id}/restore"),
        json!({"occurrence": second}),
      )
      .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);
    assert_eq!(listed_times(&scene, &id).await[1], (second, None));
    scene.app.stop().await;
  }

  async fn listed_times(scene: &Scene, id: &str) -> Vec<(i64, Option<i64>)> {
    let path = format!("/meetings?from={}&to={}", STARTS_AT - 1, STARTS_AT + 3 * DAY);
    scene.app.get(&scene.alice, &path).await.body["meetings"]
      .as_array()
      .unwrap()
      .iter()
      .filter(|meeting| meeting["id"] == id)
      .map(|meeting| {
        (
          meeting["starts_at"].as_i64().unwrap(),
          meeting["occurrence_of"].as_i64(),
        )
      })
      .collect()
  }
}
