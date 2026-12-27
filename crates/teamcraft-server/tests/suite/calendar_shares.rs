//! Personal calendars shared with single people, against a real server and Postgres
//! (docs/calendar.md §5.4, issue #2565): what each level may do, which form a write needs, how access
//! ends, and that nobody but the owner decides about it. The apps don't trust any of this; they
//! decide by the owner's signed list.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use crate::common;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_proto::GatewayEvent;
use teamcraft_server::testing::{Reply, TestApp, TestUser};

const EVENT_A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const EVENT_B: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

macro_rules! app {
  () => {
    app!(|_| {})
  };
  ($customize:expr) => {
    match TestApp::start_with($customize).await {
      Some(app) => app,
      None => return,
    }
  };
}

/// Olga shares her calendar with rita (All details) and ed (Edit); sam has no access, bob is a
/// workspace admin without access, gina a guest.
struct Scene {
  calendar: String,
  group: String,
  olga: Person,
  rita: Person,
  ed: Person,
  sam: Person,
  bob: Person,
  gina: Person,
}

struct Person {
  user: TestUser,
  id: String,
  device: String,
}

mod levels {
  use super::*;

  #[tokio::test]
  async fn readers_read_editors_write_and_only_the_owner_manages() {
    let app = app!();
    let scene = scene(&app).await;
    let first = scene.put(&app, &scene.olga, EVENT_A, 0).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let revision = first.body["object"]["revision"].as_u64().unwrap();

    // (who, may read, may write)
    let cases = [
      (&scene.olga, true, true),
      (&scene.ed, true, true),
      (&scene.rita, true, false),
      (&scene.sam, false, false),
      (&scene.bob, false, false),
      (&scene.gina, false, false),
    ];
    let mut revision = revision;
    for (person, may_read, may_write) in cases {
      let name = &person.user.username;
      let refused = if may_read {
        StatusCode::FORBIDDEN
      } else {
        StatusCode::NOT_FOUND
      };
      let listed = app.get(&person.user, "/me/calendars").await;
      let is_listed = listed.body["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .any(|calendar| calendar["id"] == scene.calendar.as_str());
      assert_eq!(is_listed, may_read, "{name} lists it");
      for path in ["objects", "changes?since=1.0"] {
        let reply = app
          .get(&person.user, &format!("/calendars/{}/{path}", scene.calendar))
          .await;
        assert_eq!(reply.status == StatusCode::OK, may_read, "{name} reads {path}");
      }
      let changed = scene.put(&app, person, EVENT_A, revision).await;
      let created = scene.put(&app, person, EVENT_B, 0).await;
      if may_write {
        assert_eq!(changed.status, StatusCode::OK, "{name}: {}", changed.body);
        assert_eq!(created.status, StatusCode::OK, "{name}: {}", created.body);
        revision = changed.body["object"]["revision"].as_u64().unwrap();
        let base = created.body["object"]["revision"].as_u64().unwrap();
        let deleted = scene.delete(&app, person, EVENT_B, base).await;
        assert_eq!(deleted.status, StatusCode::OK, "{name}: {}", deleted.body);
        // Frees the ID for the next person.
        sqlx_exec(&app, "DELETE FROM calendar_objects WHERE deleted_at IS NOT NULL").await;
      } else {
        assert_eq!(changed.status, refused, "{name}: {}", changed.body);
        assert_eq!(created.status, refused, "{name}: {}", created.body);
        let deleted = scene.delete(&app, person, EVENT_A, revision).await;
        assert_eq!(deleted.status, refused, "{name}: {}", deleted.body);
      }
      if name == "olga" {
        continue;
      }
      let id = &scene.calendar;
      let attempts = [
        app
          .patch(
            &person.user,
            &format!("/calendars/{id}"),
            json!({"expected_version": 1, "is_archived": true}),
          )
          .await,
        app
          .put(
            &person.user,
            &format!("/calendars/{id}/protection"),
            json!({"protection": "encrypted", "counter": 9, "signed_record": "eA=="}),
          )
          .await,
        app
          .put(&person.user, &format!("/calendars/{id}/share-group"), json!({}))
          .await,
        app
          .put(
            &person.user,
            &format!("/calendars/{id}/shares/{}", scene.sam.id),
            json!({"level": "edit"}),
          )
          .await,
        app.delete(&person.user, &format!("/calendars/{id}")).await,
      ];
      for (index, reply) in attempts.iter().enumerate() {
        assert_eq!(reply.status, refused, "{name}, attempt {index}: {}", reply.body);
      }
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn the_owner_sees_the_list_and_everybody_else_only_their_own_level() {
    let app = app!();
    let scene = scene(&app).await;
    let mine = scene.listed(&app, &scene.olga).await.unwrap();
    assert_eq!(mine["shares"].as_array().unwrap().len(), 2, "{mine}");
    assert!(mine["owner_user_id"].is_null() && mine["share_level"].is_null());
    let editors = scene.listed(&app, &scene.ed).await.unwrap();
    assert_eq!(editors["owner_user_id"], scene.olga.id.as_str());
    assert_eq!(editors["share_level"], "edit");
    assert_eq!(editors["conversation_id"], scene.group.as_str());
    assert!(editors["shares"].is_null(), "{editors}");
    assert!(editors["can_manage"].is_null(), "left out when false: {editors}");

    // Ed is set to All details: the next write is refused, reading goes on.
    scene.share(&app, &scene.ed, "read").await;
    assert_eq!(
      scene.listed(&app, &scene.ed).await.unwrap()["share_level"],
      "read"
    );
    let write = scene.put(&app, &scene.ed, EVENT_A, 0).await;
    assert_eq!(write.status, StatusCode::FORBIDDEN, "{}", write.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn only_member_accounts_and_no_more_than_the_limit() {
    let app = app!(|settings| settings.limits.max_calendar_shares = 2);
    let scene = scene(&app).await;
    let shares = format!("/calendars/{}/shares", scene.calendar);
    let level = json!({"level": "read"});
    for (person, status) in [
      (&scene.gina, StatusCode::BAD_REQUEST),
      (&scene.olga, StatusCode::BAD_REQUEST),
      (&scene.sam, StatusCode::CONFLICT),
    ] {
      let reply = app
        .put(
          &scene.olga.user,
          &format!("{shares}/{}", person.id),
          level.clone(),
        )
        .await;
      assert_eq!(reply.status, status, "{}: {}", person.user.username, reply.body);
    }
    let unknown = app
      .put(
        &scene.olga.user,
        &format!("{shares}/{}", scene.ed.id),
        json!({"level": "titles"}),
      )
      .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    // A change of level isn't one more person.
    scene.share(&app, &scene.rita, "edit").await;
    app.stop().await;
  }

  /// The group is nobody's chat: it isn't seen or added to through the conversation API.
  #[tokio::test]
  async fn nobody_gets_in_through_the_group() {
    let app = app!();
    let scene = scene(&app).await;
    let members = format!("/conversations/{}/members", scene.group);
    for person in [&scene.olga, &scene.ed, &scene.bob, &scene.sam] {
      let reply = app
        .post(&person.user, &members, json!({"user_id": scene.sam.id}))
        .await;
      assert!(
        reply.status.is_client_error(),
        "{}: {}",
        person.user.username,
        reply.body
      );
    }
    let read = app.get(&scene.sam.user, &members).await;
    assert_eq!(read.status, StatusCode::NOT_FOUND, "{}", read.body);
    // Whoever manages users takes a leaver out, which needs the list; nothing else of the group.
    let read = app.get(&scene.bob.user, &members).await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let group = app
      .get(&scene.bob.user, &format!("/conversations/{}", scene.group))
      .await;
    assert_eq!(group.status, StatusCode::NOT_FOUND, "{}", group.body);
    assert_eq!(scene.listed(&app, &scene.sam).await, None);
    app.stop().await;
  }
}

mod form {
  use super::*;

  #[tokio::test]
  async fn a_shared_calendar_takes_only_what_is_sealed_in_its_group() {
    let app = app!();
    let olga = person(&app, member("olga")).await;
    let calendar = personal_calendar(&app, &olga.user).await;
    let path = format!("/calendars/{calendar}/objects/{EVENT_A}");
    // Before the first share the other way round.
    let early = app.put(&olga.user, &path, group_put(&olga.device, 0)).await;
    assert_eq!(early.status, StatusCode::BAD_REQUEST, "{}", early.body);
    let own = app.put(&olga.user, &path, personal_put(&olga.device, 0)).await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.body);
    let revision = own.body["object"]["revision"].as_u64().unwrap();

    let (group, is_new) = share_group(&app, &olga.user, &calendar).await;
    assert!(is_new);
    // Asked again (a lost answer, another device): the same group.
    assert_eq!(share_group(&app, &olga.user, &calendar).await, (group, false));

    let mut plain = personal_put(&olga.device, revision);
    plain["payload"] = json!({"form": "plain", "ical": "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n"});
    let unsigned = json!({"device_id": olga.device, "base_revision": revision});
    let mut old_tombstone = unsigned.clone();
    old_tombstone["tombstone"] = json!({"content_key_id": "AQ==", "ciphertext": "eA=="});
    // Plaintext is refused for every encrypted calendar, before anything else.
    let reply = app.put(&olga.user, &path, plain).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    let reply = app
      .put(&olga.user, &path, personal_put(&olga.device, revision))
      .await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);
    assert_eq!(reply.error_code(), "calendar_shared");
    let reply = app.delete_json(&olga.user, &path, &unsigned).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    let reply = app.delete_json(&olga.user, &path, &old_tombstone).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);
    assert_eq!(reply.error_code(), "calendar_shared");
    let resealed = app
      .put(&olga.user, &path, group_put(&olga.device, revision))
      .await;
    assert_eq!(resealed.status, StatusCode::OK, "{}", resealed.body);
    app.stop().await;
  }

  /// Shared or CalDAV, not both.
  #[tokio::test]
  async fn a_readable_calendar_isnt_shared_and_a_shared_one_isnt_made_readable() {
    let app = app!();
    let scene = scene(&app).await;
    let readable = json!({"protection": "server_readable", "counter": 1, "signed_record": "c2lnbmVk"});
    let refused = app
      .put(
        &scene.olga.user,
        &format!("/calendars/{}/protection", scene.calendar),
        readable.clone(),
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.error_code(), "calendar_shared");

    let other = personal_calendar(&app, &scene.olga.user).await;
    let switched = app
      .put(
        &scene.olga.user,
        &format!("/calendars/{other}/protection"),
        readable,
      )
      .await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    let refused = app
      .put(
        &scene.olga.user,
        &format!("/calendars/{other}/share-group"),
        json!({}),
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.error_code(), "calendar_server_readable");
    app.stop().await;
  }
}

mod ending {
  use super::*;

  #[tokio::test]
  async fn a_withdrawal_counts_at_once_and_is_told() {
    let app = app!();
    let scene = scene(&app).await;
    let mut socket = ws::connect(&app, &scene.ed.user, &scene.ed.device).await;
    let path = format!("/calendars/{}/shares/{}", scene.calendar, scene.ed.id);
    let reply = app.delete(&scene.olga.user, &path).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
    // Again after a lost answer.
    let again = app.delete(&scene.olga.user, &path).await;
    assert_eq!(again.status, StatusCode::NO_CONTENT, "{}", again.body);

    assert_eq!(scene.listed(&app, &scene.ed).await, None);
    let write = scene.put(&app, &scene.ed, EVENT_A, 0).await;
    assert_eq!(write.status, StatusCode::NOT_FOUND, "{}", write.body);
    let members = scene.group_members(&app).await;
    assert!(!members.contains(&scene.ed.id), "{members:?}");
    let events = ws::events(&mut socket, Duration::from_millis(500)).await;
    assert!(events.iter().any(
      |event| matches!(event, GatewayEvent::CalendarUpdate { calendar_id, .. }
        if calendar_id.to_string() == scene.calendar)
    ));
    app.stop().await;
  }

  #[tokio::test]
  async fn people_leave_by_themselves_but_take_nobody_else_out() {
    let app = app!();
    let scene = scene(&app).await;
    let shares = format!("/calendars/{}/shares", scene.calendar);
    let other = app
      .delete(&scene.ed.user, &format!("{shares}/{}", scene.rita.id))
      .await;
    assert_eq!(other.status, StatusCode::FORBIDDEN, "{}", other.body);
    let own = app
      .delete(&scene.ed.user, &format!("{shares}/{}", scene.ed.id))
      .await;
    assert_eq!(own.status, StatusCode::NO_CONTENT, "{}", own.body);
    assert_eq!(scene.listed(&app, &scene.ed).await, None);
    assert!(scene.listed(&app, &scene.rita).await.is_some());
    app.stop().await;
  }

  /// A reactivated account, or a guest who is a member again, doesn't get back in.
  #[tokio::test]
  async fn a_leavers_access_doesnt_come_back() {
    let app = app!();
    let scene = scene(&app).await;
    let users = "UPDATE users SET";
    for (person, gone, back) in [
      (&scene.ed, "deactivated_at = now()", "deactivated_at = NULL"),
      (&scene.rita, "kind = 'guest'", "kind = 'member'"),
    ] {
      let id = &person.id;
      sqlx_exec(&app, &format!("{users} {gone} WHERE id = {id}")).await;
      sqlx_exec(&app, &format!("{users} {back} WHERE id = {id}")).await;
      assert_eq!(scene.listed(&app, person).await, None, "{}", person.user.username);
      let write = scene.put(&app, person, EVENT_A, 0).await;
      assert_eq!(write.status, StatusCode::NOT_FOUND, "{}", write.body);
    }
    let mine = scene.listed(&app, &scene.olga).await.unwrap();
    assert!(mine["shares"].is_null(), "{mine}");
    // The deactivated person stays on the group's list, so the leaver run signs the removal there.
    let members = scene.group_members(&app).await;
    assert!(members.contains(&scene.ed.id) && !members.contains(&scene.rita.id));
    let channels = app
      .get(
        &scene.bob.user,
        &format!("/admin/conversations?user_id={}", scene.ed.id),
      )
      .await;
    assert!(
      channels.body.to_string().contains(&scene.group),
      "{}",
      channels.body
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn the_group_goes_with_the_calendar() {
    let app = app!();
    let scene = scene(&app).await;
    let deleted = app
      .delete(&scene.olga.user, &format!("/calendars/{}", scene.calendar))
      .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    assert_eq!(scene.listed(&app, &scene.ed).await, None);
    let group = app
      .get(&scene.olga.user, &format!("/conversations/{}", scene.group))
      .await;
    assert_eq!(group.status, StatusCode::NOT_FOUND, "{}", group.body);
    app.stop().await;
  }
}

/// The owner signs again what somebody without the right wrote last, deletions included.
#[tokio::test]
async fn only_the_owner_signs_a_deletion_again() {
  let app = app!();
  let scene = scene(&app).await;
  let created = scene.put(&app, &scene.olga, EVENT_A, 0).await;
  let base = created.body["object"]["revision"].as_u64().unwrap();
  let deleted = scene.delete(&app, &scene.ed, EVENT_A, base).await;
  let revision = deleted.body["object"]["revision"].as_u64().unwrap();

  let objects = format!("/calendars/{}/objects", scene.calendar);
  let live = app.get(&scene.olga.user, &objects).await;
  assert_eq!(live.body["objects"], json!([]));
  let all = app
    .get(&scene.olga.user, &format!("{objects}?with_deleted=true"))
    .await;
  assert_eq!(all.body["objects"][0]["revision"], revision, "{}", all.body);
  assert_eq!(all.body["objects"][0]["writer_user_id"], scene.ed.id.as_str());

  // Somebody who may edit changes nothing about a deletion.
  scene.share(&app, &scene.rita, "edit").await;
  let editors = scene.delete(&app, &scene.rita, EVENT_A, revision).await;
  assert_eq!(editors.body["object"]["revision"], revision, "{}", editors.body);
  let owners = scene.delete(&app, &scene.olga, EVENT_A, revision).await;
  assert_eq!(owners.status, StatusCode::OK, "{}", owners.body);
  assert_eq!(owners.body["object"]["writer_user_id"], scene.olga.id.as_str());
  let renewed = owners.body["object"]["revision"].as_u64().unwrap();
  assert!(renewed > revision);
  // Once is enough.
  let again = scene.delete(&app, &scene.olga, EVENT_A, renewed).await;
  assert_eq!(again.body["object"]["revision"], renewed);
  let mine = scene.listed(&app, &scene.olga).await.unwrap();
  assert_eq!(mine["object_count"], 0);
  app.stop().await;
}

impl Scene {
  async fn put(&self, app: &TestApp, person: &Person, event: &str, base: u64) -> Reply {
    let path = format!("/calendars/{}/objects/{event}", self.calendar);
    app
      .put(&person.user, &path, group_put(&person.device, base))
      .await
  }

  async fn delete(&self, app: &TestApp, person: &Person, event: &str, base: u64) -> Reply {
    let path = format!("/calendars/{}/objects/{event}", self.calendar);
    let body = json!({
      "device_id": person.device,
      "base_revision": base,
      "tombstone": {"content_key_id": "AQ==", "mls_epoch": 1, "ciphertext": "eA=="},
    });
    app.delete_json(&person.user, &path, &body).await
  }

  async fn share(&self, app: &TestApp, person: &Person, level: &str) {
    let path = format!("/calendars/{}/shares/{}", self.calendar, person.id);
    let reply = app.put(&self.olga.user, &path, json!({"level": level})).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  }

  /// The calendar as the person's list shows it.
  async fn listed(&self, app: &TestApp, person: &Person) -> Option<Value> {
    let reply = app.get(&person.user, "/me/calendars").await;
    reply.body["calendars"]
      .as_array()
      .unwrap()
      .iter()
      .find(|calendar| calendar["id"] == self.calendar.as_str())
      .cloned()
  }

  async fn group_members(&self, app: &TestApp) -> Vec<String> {
    let path = format!("/conversations/{}/members", self.group);
    let reply = app.get(&self.olga.user, &path).await;
    reply.body["members"]
      .as_array()
      .unwrap()
      .iter()
      .map(|member| member["user"]["id"].as_str().unwrap().to_owned())
      .collect()
  }
}

async fn scene(app: &TestApp) -> Scene {
  let olga = person(app, member("olga")).await;
  let calendar = personal_calendar(app, &olga.user).await;
  let (group, _) = share_group(app, &olga.user, &calendar).await;
  let scene = Scene {
    calendar,
    group,
    olga,
    rita: person(app, member("rita")).await,
    ed: person(app, member("ed")).await,
    sam: person(app, member("sam")).await,
    bob: person(app, admin()).await,
    gina: person(app, guest("gina")).await,
  };
  scene.share(app, &scene.rita, "read").await;
  scene.share(app, &scene.ed, "edit").await;
  scene
}

async fn person(app: &TestApp, user: TestUser) -> Person {
  Person {
    id: user_id(app, &user).await,
    device: register_device(app, &user).await,
    user,
  }
}

async fn personal_calendar(app: &TestApp, user: &TestUser) -> String {
  let details = json!({"form": "sealed", "content_key_id": "AQ==", "ciphertext": "bmFtZQ=="});
  let reply = app
    .post(
      user,
      "/me/calendars",
      json!({"protection": "encrypted", "details": details}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

async fn share_group(app: &TestApp, user: &TestUser, calendar: &str) -> (String, bool) {
  let reply = app
    .put(user, &format!("/calendars/{calendar}/share-group"), json!({}))
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  let group = reply.body["conversation_id"].as_str().unwrap().to_owned();
  (group, reply.body["is_new"] == true)
}

async fn sqlx_exec(app: &TestApp, statement: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .execute(app.sql_pool())
    .await
    .unwrap();
}

/// An entry sealed with the group's key.
fn group_put(device: &str, base: u64) -> Value {
  let mut body = personal_put(device, base);
  body["payload"]["mls_epoch"] = json!(1);
  body
}

/// An entry sealed with the owner's personal key.
fn personal_put(device: &str, base: u64) -> Value {
  json!({
    "device_id": device,
    "entry_kind": "event",
    "base_revision": base,
    "payload": {"form": "sealed", "content_key_id": "AQ==", "ciphertext": "eA=="},
  })
}
