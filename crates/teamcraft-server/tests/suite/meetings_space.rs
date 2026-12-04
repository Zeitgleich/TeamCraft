//! Meetings as calendar events (docs/calendar.md §6, #2552): "Everyone in Space A" as an invitee,
//! resolved to the space's members who aren't guests at each meeting, with a chat of its own whose
//! member list follows the space; quiet invitations; answers of space members; moving one
//! occurrence of a series.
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

  /// The IDs of the users the server lists in a meeting's chat, as `user` (the organizer) reads
  /// them.
  async fn chat_members(&self, user: &TestUser, conversation: &Value) -> Vec<String> {
    let conversation = conversation.as_str().unwrap();
    let reply = self
      .app
      .get(user, &format!("/conversations/{conversation}/members"))
      .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let mut users: Vec<String> = reply.body["members"]
      .as_array()
      .unwrap()
      .iter()
      .map(|member| member["user"]["id"].as_str().unwrap().to_owned())
      .collect();
    users.sort_unstable();
    users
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

    // Its chat is a meeting chat of its own, never the space's members group.
    let group = scene
      .app
      .put(
        &scene.carol,
        &format!("/spaces/{}/members-group", scene.space),
        json!({}),
      )
      .await;
    assert_ne!(reply.body["conversation_id"], group.body["conversation_id"]);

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

  /// docs/calendar.md §6.5: the chat's member list on the server is the organizer, the people
  /// named and the space's members who aren't guests; it follows joiners, leavers and guests while
  /// the meeting is upcoming, and somebody named stays when they leave the space.
  #[tokio::test]
  async fn its_own_chat_lists_the_space_and_follows_it() {
    let scene = scene!();
    let eve_id = user_id(&scene.app, &scene.eve).await;
    let reply = scene
      .schedule(
        &scene.alice,
        json!([{"kind": "space_members", "space_id": scene.space}, {"kind": "user", "user_id": eve_id}]),
        Value::Null,
      )
      .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let chat = reply.body["conversation_id"].clone();
    let (alice, carol) = (
      user_id(&scene.app, &scene.alice).await,
      user_id(&scene.app, &scene.carol).await,
    );
    let mut expected = vec![alice.clone(), carol.clone(), eve_id.clone()];
    expected.sort_unstable();
    assert_eq!(
      scene.chat_members(&scene.alice, &chat).await,
      expected,
      "never the space's guest"
    );

    // A joiner is listed; a member made a guest and one removed from the space are not.
    let (dave, frank) = (member("dave"), member("frank"));
    let (dave_id, frank_id) = (
      user_id(&scene.app, &dave).await,
      user_id(&scene.app, &frank).await,
    );
    add_space_member(&scene.app, &scene.alice, &scene.space, &dave_id, "member").await;
    add_space_member(&scene.app, &scene.alice, &scene.space, &frank_id, "member").await;
    assert!(scene.chat_members(&scene.alice, &chat).await.contains(&dave_id));
    let demoted = scene
      .app
      .patch(
        &scene.alice,
        &format!("/spaces/{}/members/{carol}", scene.space),
        json!({"role": "guest"}),
      )
      .await;
    assert!(demoted.status.is_success(), "{}", demoted.body);
    let removed = scene
      .app
      .delete(
        &scene.alice,
        &format!("/spaces/{}/members/{frank_id}", scene.space),
      )
      .await;
    assert!(removed.status.is_success(), "{}", removed.body);
    let listed = scene.chat_members(&scene.alice, &chat).await;
    assert!(!listed.contains(&carol), "a guest of the space leaves its chat");
    assert!(
      !listed.contains(&frank_id),
      "a leaver of the space leaves its chat"
    );
    assert!(listed.contains(&dave_id));

    // Somebody named stays when they leave the space.
    add_space_member(&scene.app, &scene.alice, &scene.space, &eve_id, "member").await;
    let left = scene
      .app
      .delete(&scene.alice, &format!("/spaces/{}/members/{eve_id}", scene.space))
      .await;
    assert!(left.status.is_success(), "{}", left.body);
    assert!(scene.chat_members(&scene.alice, &chat).await.contains(&eve_id));
    scene.app.stop().await;
  }

  #[tokio::test]
  async fn anybody_beside_the_space_but_one_space_at_most() {
    let scene = scene!();
    let eve_id = user_id(&scene.app, &scene.eve).await;
    let carol_id = user_id(&scene.app, &scene.carol).await;
    let space = scene.space.clone();
    // An outsider by name and somebody by address next to the space, as in any meeting.
    let beside = scene
      .schedule(
        &scene.alice,
        json!([
          {"kind": "space_members", "space_id": space},
          {"kind": "user", "user_id": eve_id},
          {"kind": "external", "email": "x@example.org"}
        ]),
        Value::Null,
      )
      .await;
    assert_eq!(beside.status, StatusCode::CREATED, "{}", beside.body);
    assert!(
      scene
        .listed(&scene.eve)
        .await
        .contains(&beside.body["id"].as_str().unwrap().to_owned())
    );
    let unknown = scene
      .schedule(&scene.alice, json!([{"kind": "robot"}]), Value::Null)
      .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST, "{}", unknown.body);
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
    let again = scene.schedule(&scene.alice, scene.everyone(), Value::Null).await;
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
