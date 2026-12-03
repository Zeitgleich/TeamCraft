//! Calendars against a real server and Postgres (docs/calendar.md §4, §5, §11, issue #2545): who
//! may create, read, write and manage personal and team calendars, revisions with compare-and-swap,
//! retried writes, sync by token with paging and expiry, limits, and the `calendar_update` event.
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

/// Owner alice made the space (its admin); carol is a member, gina a guest of it; eve is a member of
/// the instance outside the space; bob is a server admin outside it.
struct Scene {
  space: String,
  alice: TestUser,
  carol: TestUser,
  gina: TestUser,
  eve: TestUser,
  bob: TestUser,
}

mod roles {
  use super::*;

  #[tokio::test]
  async fn space_admins_and_server_admins_create_team_calendars_nobody_else() {
    let app = app!();
    let scene = scene(&app).await;
    let path = format!("/spaces/{}/calendars", scene.space);
    assert_eq!(
      app.post(&scene.carol, &path, team_body("C")).await.status,
      StatusCode::FORBIDDEN
    );
    assert_eq!(
      app.post(&scene.gina, &path, team_body("G")).await.status,
      StatusCode::FORBIDDEN
    );
    // An invite-only space an outsider can't see.
    assert_eq!(
      app.post(&scene.eve, &path, team_body("E")).await.status,
      StatusCode::NOT_FOUND
    );
    for (user, name) in [(&scene.alice, "Team A"), (&scene.bob, "Team B")] {
      let reply = app.post(user, &path, team_body(name)).await;
      assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
      assert_eq!(reply.body["kind"], "team");
      assert_eq!(reply.body["details"]["name"], name);
      assert_eq!(reply.body["can_manage"], true);
    }
    app.stop().await;
  }

  /// docs/calendar.md §4.2a: workspace owners and admins create whole-team calendars, every member
  /// (in a space or not) reads and writes them, only owners and admins manage them, guests never
  /// reach them, and the limit holds.
  #[tokio::test]
  async fn whole_team_calendars_are_the_workspace_admins_and_every_members() {
    let app = app!(|settings| settings.limits.max_workspace_calendars = 2);
    let scene = scene(&app).await;
    let path = "/workspace/calendars";
    for user in [&scene.carol, &scene.gina, &scene.eve] {
      assert_eq!(
        app.post(user, path, team_body("X")).await.status,
        StatusCode::FORBIDDEN,
        "{}",
        user.username
      );
    }
    let mut ids = Vec::new();
    for (user, name) in [(&scene.alice, "Vacation"), (&scene.bob, "Holidays")] {
      let mut body = team_body(name);
      body["edit_rule"] = json!("creator_and_admins");
      let reply = app.post(user, path, body).await;
      assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
      assert_eq!(reply.body["kind"], "workspace");
      assert_eq!(reply.body["edit_rule"], "creator_and_admins");
      assert!(reply.body.get("space_id").is_none());
      assert!(
        reply.body["conversation_id"].is_string(),
        "linked to the members group"
      );
      ids.push(reply.id());
    }
    let full = app.post(&scene.alice, path, team_body("Third")).await;
    assert_eq!(full.status, StatusCode::CONFLICT, "{}", full.body);
    let calendar = ids[0].clone();

    let listed = |reply: &Reply| {
      reply.body["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == calendar.as_str())
    };
    for (user, expected) in [
      (&scene.alice, true),
      (&scene.carol, true),
      (&scene.eve, true),
      (&scene.bob, true),
      (&scene.gina, false),
    ] {
      assert_eq!(
        listed(&app.get(user, "/me/calendars").await),
        expected,
        "{}",
        user.username
      );
    }
    let objects = format!("/calendars/{calendar}/objects/{EVENT_A}");
    let eve_device = register_device(&app, &scene.eve).await;
    let written = app
      .put(&scene.eve, &objects, sealed_put(&eve_device, 0, b"one"))
      .await;
    assert_eq!(written.status, StatusCode::OK, "{}", written.body);
    let gina_device = register_device(&app, &scene.gina).await;
    assert_eq!(
      app
        .put(&scene.gina, &objects, sealed_put(&gina_device, 1, b"x"))
        .await
        .status,
      StatusCode::NOT_FOUND
    );

    let manage = format!("/calendars/{calendar}");
    let rename = json!({"expected_version": 1, "details": {"form": "plain", "name": "Leave"}});
    assert_eq!(
      app.patch(&scene.carol, &manage, rename.clone()).await.status,
      StatusCode::FORBIDDEN
    );
    // The edit rule changes only with a new anchor.
    let rule_alone = json!({"expected_version": 1, "edit_rule": "everyone"});
    assert_eq!(
      app.patch(&scene.alice, &manage, rule_alone).await.status,
      StatusCode::BAD_REQUEST
    );
    let renamed = app.patch(&scene.bob, &manage, rename).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    assert_eq!(
      app.delete(&scene.eve, &manage).await.status,
      StatusCode::FORBIDDEN
    );
    assert_eq!(
      app.delete(&scene.alice, &manage).await.status,
      StatusCode::NO_CONTENT
    );
    app.stop().await;
  }

  /// docs/calendar.md §5.1: any member mirrors a team calendar's protection switch (the group's
  /// signed context decides), a guest can't, and the audit log names who did it.
  #[tokio::test]
  async fn a_member_mirrors_a_team_calendars_switch_and_it_is_audited() {
    let app = app!();
    let scene = scene(&app).await;
    let calendar = team_calendar(&app, &scene, "encrypted").await;
    let path = format!("/calendars/{calendar}/protection");
    let readable = json!({"protection": "server_readable", "counter": 1});
    assert_eq!(
      app.put(&scene.gina, &path, readable.clone()).await.status,
      StatusCode::NOT_FOUND
    );
    let switched = app.put(&scene.carol, &path, readable).await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert_eq!(switched.body["protection"], "server_readable");
    let carol_id = user_id(&app, &scene.carol).await;
    let audited: i64 =
      teamcraft_db::testing::sqlx::query_scalar(teamcraft_db::testing::sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM audit_log WHERE action = 'team_calendar_protection_changed'
       AND target_id = {calendar} AND actor_user_id = {carol_id}"
      )))
      .fetch_one(app.sql_pool())
      .await
      .unwrap();
    assert_eq!(audited, 1);
    app.stop().await;
  }

  /// The workspace's one members group: every member account, no guest; asked again, the same.
  #[tokio::test]
  async fn the_workspace_has_one_members_group_of_its_member_accounts() {
    let app = app!();
    let scene = scene(&app).await;
    assert_eq!(
      app
        .put(&scene.gina, "/workspace/members-group", json!({}))
        .await
        .status,
      StatusCode::FORBIDDEN
    );
    let made = app.put(&scene.carol, "/workspace/members-group", json!({})).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    assert_eq!(made.body["is_new"], true);
    let again = app.put(&scene.eve, "/workspace/members-group", json!({})).await;
    assert_eq!(again.body["conversation_id"], made.body["conversation_id"]);
    assert!(again.body.get("is_new").is_none());
    let group = made.body["conversation_id"].as_str().unwrap().to_owned();
    let members: Vec<String> = teamcraft_db::testing::sqlx::query_scalar::<_, i64>(
      teamcraft_db::testing::sqlx::AssertSqlSafe(format!(
        "SELECT u.id FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.conversation_id = {group} AND u.kind = 'guest'"
      )),
    )
    .fetch_all(app.sql_pool())
    .await
    .unwrap()
    .into_iter()
    .map(|id| id.to_string())
    .collect();
    assert!(members.is_empty(), "no guest in the group");
    app.stop().await;
  }

  #[tokio::test]
  async fn only_non_guest_members_of_the_space_read_and_write_a_team_calendar() {
    let app = app!();
    let scene = scene(&app).await;
    let calendar = team_calendar(&app, &scene, "encrypted").await;
    let objects = format!("/calendars/{calendar}/objects/{EVENT_A}");

    for (user, expected) in [
      (&scene.alice, StatusCode::OK),
      (&scene.carol, StatusCode::OK),
      (&scene.gina, StatusCode::NOT_FOUND),
      (&scene.eve, StatusCode::NOT_FOUND),
      // A server admin outside the space manages it, but reads nothing.
      (&scene.bob, StatusCode::FORBIDDEN),
    ] {
      let reply = app.get(user, &format!("/calendars/{calendar}/objects")).await;
      assert_eq!(reply.status, expected, "{}: {}", user.username, reply.body);
    }
    let listed = |reply: &Reply| {
      reply.body["calendars"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == calendar.as_str())
    };
    assert!(listed(&app.get(&scene.carol, "/me/calendars").await));
    assert!(!listed(&app.get(&scene.gina, "/me/calendars").await));
    assert!(!listed(&app.get(&scene.eve, "/me/calendars").await));

    let carol_device = register_device(&app, &scene.carol).await;
    let written = app
      .put(&scene.carol, &objects, sealed_put(&carol_device, 0, b"one"))
      .await;
    assert_eq!(written.status, StatusCode::OK, "{}", written.body);
    for user in [&scene.gina, &scene.eve, &scene.bob] {
      let device = register_device(&app, user).await;
      let reply = app.put(user, &objects, sealed_put(&device, 0, b"x")).await;
      assert!(
        matches!(reply.status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
        "{}: {}",
        user.username,
        reply.status
      );
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn members_use_a_team_calendar_but_only_admins_manage_it() {
    let app = app!();
    let scene = scene(&app).await;
    let calendar = team_calendar(&app, &scene, "encrypted").await;
    let path = format!("/calendars/{calendar}");
    let rename = |version: u64, name: &str| json!({"expected_version": version, "details": {"form": "plain", "name": name}});

    assert_eq!(
      app.patch(&scene.carol, &path, rename(1, "X")).await.status,
      StatusCode::FORBIDDEN
    );
    assert_eq!(
      app.patch(&scene.gina, &path, rename(1, "X")).await.status,
      StatusCode::NOT_FOUND
    );
    let renamed = app.patch(&scene.alice, &path, rename(1, "Renamed")).await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.body);
    assert_eq!(renamed.body["version"], 2);
    // A stale version is refused with the current one.
    let stale = app.patch(&scene.bob, &path, rename(1, "Late")).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.error_code(), "version_conflict");
    assert_eq!(stale.body["current_version"], 2);
    let by_admin = app.patch(&scene.bob, &path, rename(2, "Admin")).await;
    assert_eq!(by_admin.status, StatusCode::OK, "{}", by_admin.body);
    // Sealed details are for personal calendars.
    let sealed = json!({"expected_version": 3, "details": {"form": "sealed", "content_key_id": "AQ==", "ciphertext": "AQ=="}});
    assert_eq!(
      app.patch(&scene.alice, &path, sealed).await.status,
      StatusCode::BAD_REQUEST
    );

    assert_eq!(
      app.delete(&scene.carol, &path).await.status,
      StatusCode::FORBIDDEN
    );
    assert_eq!(
      app.delete(&scene.alice, &path).await.status,
      StatusCode::NO_CONTENT
    );
    assert_eq!(
      app
        .get(&scene.carol, &format!("{path}/objects"))
        .await
        .error_code(),
      "calendar_not_found"
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn a_personal_calendar_is_its_owner_s_alone_guests_included() {
    let app = app!();
    let scene = scene(&app).await;
    let gina_calendar = personal_calendar(&app, &scene.gina, true).await;
    for user in [&scene.alice, &scene.bob, &scene.carol] {
      let reply = app
        .get(user, &format!("/calendars/{gina_calendar}/objects"))
        .await;
      assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", user.username);
      assert_eq!(reply.error_code(), "calendar_not_found");
    }
    let mine = app.get(&scene.gina, "/me/calendars").await;
    assert_eq!(mine.body["calendars"][0]["id"], gina_calendar.as_str());
    assert_eq!(mine.body["calendars"][0]["is_default"], true);
    app.stop().await;
  }
}

mod personal {
  use super::*;

  #[tokio::test]
  async fn the_default_calendar_exists_once_and_stays() {
    let app = app!(|settings| settings.limits.max_personal_calendars = 2);
    let carol = member("carol");
    let first = personal_calendar(&app, &carol, true).await;
    // A second first device asks again: the same calendar.
    assert_eq!(personal_calendar(&app, &carol, true).await, first);
    let reply = app.delete(&carol, &format!("/calendars/{first}")).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.error_code(), "calendar_is_default");

    let key = client_id(7);
    let body = json!({"protection": "encrypted", "details": sealed_details(), "idempotency_key": key});
    let sport = app.post(&carol, "/me/calendars", body.clone()).await;
    assert_eq!(sport.status, StatusCode::OK, "{}", sport.body);
    // A retry with the same key creates nothing new.
    assert_eq!(app.post(&carol, "/me/calendars", body).await.id(), sport.id());
    let over = app
      .post(
        &carol,
        "/me/calendars",
        json!({"protection": "encrypted", "details": sealed_details()}),
      )
      .await;
    assert_eq!(over.status, StatusCode::CONFLICT);
    assert_eq!(over.error_code(), "calendar_limit");
    assert_eq!(
      app
        .delete(&carol, &format!("/calendars/{}", sport.id()))
        .await
        .status,
      StatusCode::NO_CONTENT
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn malformed_calendars_are_refused() {
    let app = app!();
    let carol = member("carol");
    for body in [
      json!({"protection": "split", "details": sealed_details()}),
      json!({"protection": "encrypted", "details": {"form": "later"}}),
      json!({"protection": "encrypted", "details": {"form": "plain", "name": " padded "}}),
      json!({"protection": "encrypted", "details": {"form": "plain", "name": "A", "color": "blue"}}),
      json!({"protection": "encrypted", "details": {"form": "sealed", "content_key_id": "", "ciphertext": "AQ=="}}),
    ] {
      let reply = app.post(&carol, "/me/calendars", body.clone()).await;
      assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}: {}", reply.body);
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn a_protection_switch_is_signed_and_only_moves_forward() {
    let app = app!();
    let carol = member("carol");
    let calendar = personal_calendar(&app, &carol, true).await;
    let path = format!("/calendars/{calendar}/protection");
    let unsigned = app
      .put(
        &carol,
        &path,
        json!({"protection": "server_readable", "counter": 1}),
      )
      .await;
    assert_eq!(unsigned.status, StatusCode::BAD_REQUEST);
    let switch = json!({"protection": "server_readable", "counter": 1, "signed_record": "c2lnbmVk"});
    let switched = app.put(&carol, &path, switch.clone()).await;
    assert_eq!(switched.status, StatusCode::OK, "{}", switched.body);
    assert_eq!(switched.body["protection"], "server_readable");
    assert_eq!(switched.body["protection_counter"], 1);
    assert_eq!(switched.body["protection_record"], "c2lnbmVk");
    // The same switch again changes nothing; an older or equal other one is stale.
    assert_eq!(app.put(&carol, &path, switch).await.status, StatusCode::OK);
    let rollback = app
      .put(
        &carol,
        &path,
        json!({"protection": "encrypted", "counter": 1, "signed_record": "b2xk"}),
      )
      .await;
    assert_eq!(rollback.status, StatusCode::CONFLICT);
    assert_eq!(rollback.body["current_version"], 1);
    assert_eq!(
      app
        .put(
          &member("eve"),
          &path,
          json!({"protection": "encrypted", "counter": 2, "signed_record": "eA=="})
        )
        .await
        .status,
      StatusCode::NOT_FOUND
    );
    app.stop().await;
  }
}

mod objects {
  use super::*;

  #[tokio::test]
  async fn writes_compare_revisions_and_retries_change_nothing() {
    let app = app!();
    let carol = member("carol");
    let device = register_device(&app, &carol).await;
    let calendar = personal_calendar(&app, &carol, true).await;
    let path = format!("/calendars/{calendar}/objects/{EVENT_A}");

    let first = app.put(&carol, &path, sealed_put(&device, 0, b"one")).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let revision = first.body["object"]["revision"].as_u64().unwrap();
    assert_eq!(first.body["object"]["event_id"], EVENT_A);
    // The answer got lost and the device sends it again: the same object, nothing new.
    let retry = app.put(&carol, &path, sealed_put(&device, 0, b"one")).await;
    assert_eq!(retry.status, StatusCode::OK);
    assert_eq!(retry.body["object"]["revision"], revision);
    // Another device that didn't see the first write: stale.
    let other_device = register_device(&app, &carol).await;
    let stale = app.put(&carol, &path, sealed_put(&other_device, 0, b"two")).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.error_code(), "version_conflict");
    assert_eq!(stale.body["current_version"], revision);
    let edited = app
      .put(&carol, &path, sealed_put(&other_device, revision, b"two"))
      .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert!(edited.body["object"]["revision"].as_u64().unwrap() > revision);

    // An override of one occurrence is its own object.
    let mut occurrence = sealed_put(&device, 0, b"moved");
    occurrence["occurrence"] = json!("k-20261203");
    let overridden = app.put(&carol, &path, occurrence).await;
    assert_eq!(overridden.status, StatusCode::OK, "{}", overridden.body);
    assert_eq!(overridden.body["object"]["occurrence"], "k-20261203");
    let listing = app.get(&carol, &format!("/calendars/{calendar}/objects")).await;
    assert_eq!(listing.body["objects"].as_array().unwrap().len(), 2);
    app.stop().await;
  }

  #[tokio::test]
  async fn payloads_devices_and_kinds_are_checked() {
    let app = app!(|settings| settings.limits.max_calendar_payload_bytes = 1024);
    let (carol, eve) = (member("carol"), member("eve"));
    let device = register_device(&app, &carol).await;
    let eve_device = register_device(&app, &eve).await;
    let encrypted = personal_calendar(&app, &carol, true).await;
    let path = format!("/calendars/{encrypted}/objects/{EVENT_A}");

    let plain = json!({"device_id": device, "entry_kind": "event", "base_revision": 0, "payload": {"form": "plain", "ical": "BEGIN:VCALENDAR"}});
    let mut unknown_kind = sealed_put(&device, 0, b"x");
    unknown_kind["entry_kind"] = json!("journal");
    let mut unknown_form = sealed_put(&device, 0, b"x");
    unknown_form["payload"] = json!({"form": "split"});
    for (case, body, status) in [
      ("plain in an encrypted calendar", plain, StatusCode::BAD_REQUEST),
      ("unknown kind", unknown_kind, StatusCode::BAD_REQUEST),
      ("unknown form", unknown_form, StatusCode::BAD_REQUEST),
      (
        "too large",
        sealed_put(&device, 0, &[7; 1025]),
        StatusCode::PAYLOAD_TOO_LARGE,
      ),
      (
        "another user's device",
        sealed_put(&eve_device, 0, b"x"),
        StatusCode::FORBIDDEN,
      ),
    ] {
      let reply = app.put(&carol, &path, body).await;
      assert_eq!(reply.status, status, "{case}: {}", reply.body);
    }
    let bad_id = app
      .put(
        &carol,
        &format!("/calendars/{encrypted}/objects/not-a-uuid"),
        sealed_put(&device, 0, b"x"),
      )
      .await;
    assert_eq!(bad_id.status, StatusCode::BAD_REQUEST);

    let readable = app
      .post(
        &carol,
        "/me/calendars",
        json!({"protection": "server_readable", "details": {"form": "plain", "name": "Shared"}}),
      )
      .await
      .id();
    let readable_path = format!("/calendars/{readable}/objects/{EVENT_A}");
    let ical = json!({"device_id": device, "entry_kind": "task", "base_revision": 0, "payload": {"form": "plain", "ical": format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{EVENT_A}\r\nSUMMARY:Call back\r\nEND:VTODO\r\nEND:VCALENDAR\r\n")}});
    let stored = app.put(&carol, &readable_path, ical).await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.body);
    assert_eq!(stored.body["object"]["entry_kind"], "task");
    assert_eq!(
      app
        .put(&carol, &readable_path, sealed_put(&device, 0, b"x"))
        .await
        .status,
      StatusCode::BAD_REQUEST
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn archived_calendars_and_full_calendars_take_no_writes() {
    let app = app!(|settings| settings.limits.max_events_per_calendar = 1);
    let carol = member("carol");
    let device = register_device(&app, &carol).await;
    let calendar = personal_calendar(&app, &carol, true).await;
    let objects = format!("/calendars/{calendar}/objects");
    assert_eq!(
      app
        .put(
          &carol,
          &format!("{objects}/{EVENT_A}"),
          sealed_put(&device, 0, b"a")
        )
        .await
        .status,
      StatusCode::OK
    );
    let full = app
      .put(
        &carol,
        &format!("{objects}/{EVENT_B}"),
        sealed_put(&device, 0, b"b"),
      )
      .await;
    assert_eq!(full.status, StatusCode::CONFLICT);
    assert_eq!(full.error_code(), "calendar_limit");

    let archived = app
      .patch(
        &carol,
        &format!("/calendars/{calendar}"),
        json!({"expected_version": 1, "is_archived": true}),
      )
      .await;
    assert_eq!(archived.body["is_archived"], true);
    let refused = app
      .put(
        &carol,
        &format!("{objects}/{EVENT_A}"),
        sealed_put(&device, 1, b"c"),
      )
      .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.error_code(), "calendar_archived");
    app.stop().await;
  }
}

mod sync {
  use super::*;

  #[tokio::test]
  async fn changes_come_by_token_in_pages_deletions_included() {
    let app = app!();
    let carol = member("carol");
    let device = register_device(&app, &carol).await;
    let calendar = personal_calendar(&app, &carol, true).await;
    let start = app.get(&carol, "/me/calendars").await.body["calendars"][0]["sync_token"]
      .as_str()
      .unwrap()
      .to_owned();
    let objects = format!("/calendars/{calendar}/objects");
    let a = app
      .put(
        &carol,
        &format!("{objects}/{EVENT_A}"),
        sealed_put(&device, 0, b"a"),
      )
      .await;
    app
      .put(
        &carol,
        &format!("{objects}/{EVENT_B}"),
        sealed_put(&device, 0, b"b"),
      )
      .await;
    let a_revision = a.body["object"]["revision"].as_u64().unwrap();

    // Deleting from an encrypted calendar takes a signed tombstone.
    let unsigned = json!({"device_id": device, "base_revision": a_revision});
    assert_eq!(
      app
        .delete_json(&carol, &format!("{objects}/{EVENT_A}"), &unsigned)
        .await
        .status,
      StatusCode::BAD_REQUEST
    );
    let deletion = json!({"device_id": device, "base_revision": a_revision, "tombstone": {"content_key_id": "AQ==", "ciphertext": "ZGVs"}});
    let deleted = app
      .delete_json(&carol, &format!("{objects}/{EVENT_A}"), &deletion)
      .await;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(deleted.body["object"]["is_deleted"], true);

    // Two per page: B, then A's tombstone.
    let first = changes(&app, &carol, &calendar, &start, 2).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(first.body["has_more"], false);
    let events: Vec<&Value> = first.body["changes"].as_array().unwrap().iter().collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["event_id"], EVENT_B);
    assert_eq!(events[1]["event_id"], EVENT_A);
    assert_eq!(events[1]["is_deleted"], true);
    assert_eq!(events[1]["payload"]["ciphertext"], "ZGVs");
    let one = changes(&app, &carol, &calendar, &start, 1).await;
    assert_eq!(one.body["has_more"], true);
    let rest = changes(
      &app,
      &carol,
      &calendar,
      one.body["sync_token"].as_str().unwrap(),
      1,
    )
    .await;
    assert_eq!(rest.body["changes"][0]["event_id"], EVENT_A);
    let now = first.body["sync_token"].as_str().unwrap();
    assert!(
      changes(&app, &carol, &calendar, now, 10).await.body["changes"]
        .as_array()
        .unwrap()
        .is_empty()
    );

    // The listing holds only live objects.
    let listing = app.get(&carol, &format!("{objects}?limit=1")).await;
    assert_eq!(listing.body["objects"].as_array().unwrap().len(), 1);
    assert!(listing.body.get("next_after").is_none(), "{}", listing.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn unknown_future_and_pruned_tokens_ask_for_a_full_resync() {
    let app = app!();
    let carol = member("carol");
    let device = register_device(&app, &carol).await;
    let calendar = personal_calendar(&app, &carol, true).await;
    let objects = format!("/calendars/{calendar}/objects");
    app
      .put(
        &carol,
        &format!("{objects}/{EVENT_A}"),
        sealed_put(&device, 0, b"a"),
      )
      .await;
    for token in ["garbage", "2.1", "1.999"] {
      let reply = changes(&app, &carol, &calendar, token, 10).await;
      assert_eq!(reply.status, StatusCode::GONE, "{token}");
      assert_eq!(reply.error_code(), "calendar_sync_token_expired");
    }
    // Tombstones up to 1 were pruned: a device at 0 can't be told what it missed.
    sqlx_exec(
      &app,
      &format!("UPDATE calendars SET pruned_seq = 1 WHERE id = {calendar}"),
    )
    .await;
    assert_eq!(
      changes(&app, &carol, &calendar, "1.0", 10).await.status,
      StatusCode::GONE
    );
    assert_eq!(
      changes(&app, &carol, &calendar, "1.1", 10).await.status,
      StatusCode::OK
    );
    app.stop().await;
  }

  #[tokio::test]
  async fn team_members_hear_of_changes_guests_and_outsiders_don_t() {
    let app = app!();
    let scene = scene(&app).await;
    let calendar = team_calendar(&app, &scene, "encrypted").await;
    let carol_device = register_device(&app, &scene.carol).await;
    let gina_device = register_device(&app, &scene.gina).await;
    let eve_device = register_device(&app, &scene.eve).await;
    let mut carol_socket = ws::connect(&app, &scene.carol, &carol_device).await;
    let mut gina_socket = ws::connect(&app, &scene.gina, &gina_device).await;
    let mut eve_socket = ws::connect(&app, &scene.eve, &eve_device).await;

    let written = app
      .put(
        &scene.carol,
        &format!("/calendars/{calendar}/objects/{EVENT_A}"),
        sealed_put(&carol_device, 0, b"a"),
      )
      .await;
    let token = written.body["sync_token"].as_str().unwrap().to_owned();
    let heard = |events: &[GatewayEvent]| {
      events.iter().any(|event| {
        matches!(event, GatewayEvent::CalendarUpdate { calendar_id, sync_token, .. }
          if calendar_id.to_string() == calendar && sync_token.as_str() == token)
      })
    };
    assert!(heard(
      &ws::events(&mut carol_socket, Duration::from_millis(500)).await
    ));
    assert!(!heard(
      &ws::events(&mut gina_socket, Duration::from_millis(200)).await
    ));
    assert!(!heard(
      &ws::events(&mut eve_socket, Duration::from_millis(200)).await
    ));
    app.stop().await;
  }
}

mod members_group {
  use super::*;

  /// docs/calendar.md §5.2: one members group per space, made on first need, holding the space's
  /// members who aren't guests (also later ones), linked to its team calendars.
  #[tokio::test]
  async fn the_space_has_one_members_group_of_its_non_guest_members() {
    let app = app!();
    let scene = scene(&app).await;
    let path = format!("/spaces/{}/members-group", scene.space);
    for user in [&scene.gina, &scene.bob] {
      let reply = app.put(user, &path, json!({})).await;
      assert!(
        matches!(reply.status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "{}: {}",
        user.username,
        reply.status
      );
    }
    let calendar = team_calendar(&app, &scene, "encrypted").await;
    let made = app.put(&scene.carol, &path, json!({})).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    assert!(made.body.get("is_new").is_none(), "the team calendar made it");
    let group = made.body["conversation_id"].as_str().unwrap().to_owned();
    let listed = app.get(&scene.carol, "/me/calendars").await;
    let entry = listed.body["calendars"]
      .as_array()
      .unwrap()
      .iter()
      .find(|entry| entry["id"] == calendar.as_str())
      .unwrap()
      .clone();
    assert_eq!(entry["conversation_id"], group.as_str());

    let members = |reply: &Reply| -> Vec<String> {
      reply.body["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["user"]["username"].as_str().unwrap().to_owned())
        .collect()
    };
    let before = members(
      &app
        .get(&scene.alice, &format!("/conversations/{group}/members"))
        .await,
    );
    assert!(before.contains(&"carol".to_owned()) && !before.contains(&"gina".to_owned()));

    // A later member joins it; a member made a guest leaves it.
    let eve_id = user_id(&app, &scene.eve).await;
    add_space_member(&app, &scene.alice, &scene.space, &eve_id, "member").await;
    let carol_id = user_id(&app, &scene.carol).await;
    let demoted = app
      .patch(
        &scene.alice,
        &format!("/spaces/{}/members/{carol_id}", scene.space),
        json!({"role": "guest"}),
      )
      .await;
    assert!(demoted.status.is_success(), "{}", demoted.body);
    let after = members(
      &app
        .get(&scene.alice, &format!("/conversations/{group}/members"))
        .await,
    );
    assert!(after.contains(&"eve".to_owned()), "{after:?}");
    assert!(!after.contains(&"carol".to_owned()), "{after:?}");
    app.stop().await;
  }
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
    gina,
    eve,
    bob,
  }
}

async fn team_calendar(app: &TestApp, scene: &Scene, protection: &str) -> String {
  let mut body = team_body("Team");
  body["protection"] = json!(protection);
  let reply = app
    .post(&scene.alice, &format!("/spaces/{}/calendars", scene.space), body)
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

async fn personal_calendar(app: &TestApp, user: &TestUser, is_default: bool) -> String {
  let reply = app
    .post(
      user,
      "/me/calendars",
      json!({"protection": "encrypted", "details": sealed_details(), "is_default": is_default}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.id()
}

async fn changes(app: &TestApp, user: &TestUser, calendar: &str, since: &str, limit: u32) -> Reply {
  app
    .get(
      user,
      &format!("/calendars/{calendar}/changes?since={since}&limit={limit}"),
    )
    .await
}

async fn sqlx_exec(app: &TestApp, statement: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(statement.to_owned()))
    .execute(app.sql_pool())
    .await
    .unwrap();
}

fn team_body(name: &str) -> Value {
  json!({"protection": "encrypted", "name": name, "color": "#3366cc", "anchor": "YW5jaG9y"})
}

fn sealed_details() -> Value {
  json!({"form": "sealed", "content_key_id": "AQ==", "mls_epoch": 0, "ciphertext": "bmFtZQ=="})
}

fn sealed_put(device: &str, base: u64, ciphertext: &[u8]) -> Value {
  use base64::Engine;
  json!({
    "device_id": device,
    "entry_kind": "event",
    "base_revision": base,
    "payload": {
      "form": "sealed",
      "content_key_id": "AQ==",
      "ciphertext": base64::engine::general_purpose::STANDARD.encode(ciphertext),
    },
  })
}
