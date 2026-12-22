//! Taking somebody out of a members group (docs/calendar.md §9.3, issue #2800) against a real server
//! and Postgres: a space's group and the workspace's, which "Delete account", "Remove from all
//! chats" and the leaver run go through like channels. Who manages users may do it, also from
//! outside the group; nobody else, and direct messages stay refused.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use base64::Engine as _;
use reqwest::StatusCode;
use serde_json::json;
use teamcraft_server::testing::{TestApp, TestUser};

use crate::common::*;

macro_rules! app {
  () => {
    match TestApp::start_with(|_| {}).await {
      Some(app) => app,
      None => return,
    }
  };
}

/// Owner alice made the space (its admin); carol and dave are members of it, dave as its second space
/// admin, gina a guest; eve is a member of the instance outside the space; bob is a server admin
/// outside it.
struct Scene {
  space_group: String,
  workspace_group: String,
  alice: TestUser,
  carol: TestUser,
  dave: TestUser,
  gina: TestUser,
  eve: TestUser,
  bob: TestUser,
  carol_id: String,
}

mod managing_users {
  use super::*;

  /// The whole way of "Delete account": the list names both groups, and for each the check, the
  /// signed change posted from outside and the server's removal go through, then the deletion.
  #[tokio::test]
  async fn an_admin_outside_the_groups_removes_from_both_then_deletes_the_account() {
    let app = app!();
    let scene = scene(&app).await;
    let device = register_device(&app, &scene.bob).await;
    take_off_list(&app, &scene.workspace_group, &user_id(&app, &scene.bob).await).await;

    let mut listed = conversations_of(&app, &scene.bob, &scene.carol_id).await;
    listed.sort();
    let mut both = vec![scene.space_group.clone(), scene.workspace_group.clone()];
    both.sort();
    assert_eq!(listed, both);

    for group in &both {
      let checked = app.get(&scene.bob, &check_path(group, &scene.carol_id)).await;
      assert_eq!(checked.status, StatusCode::NO_CONTENT, "{}", checked.body);
      let posted = app
        .post(
          &scene.bob,
          &format!("/conversations/{group}/mls/messages"),
          proposal(&device),
        )
        .await;
      assert!(posted.status.is_success(), "{}", posted.body);
      // Twice: a retry after a lost answer succeeds.
      for _ in 0..2 {
        let removed = app.delete(&scene.bob, &member_path(group, &scene.carol_id)).await;
        assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
      }
      assert!(!is_member(&app, group, &scene.carol_id).await);
      // What the admin's device reads before it signs a removal again.
      let members = app
        .get(&scene.bob, &format!("/conversations/{group}/members"))
        .await;
      assert_eq!(members.status, StatusCode::OK, "{}", members.body);
      assert_eq!(system_events(&app, group).await, 0, "never shown as a chat");
    }
    assert!(
      conversations_of(&app, &scene.bob, &scene.carol_id)
        .await
        .is_empty()
    );
    let deleted = app
      .delete(&scene.bob, &format!("/admin/users/{}", scene.carol_id))
      .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    app.stop().await;
  }

  /// Between the removal and the deletion the person is still an active member of the space. Their
  /// app's requests and sign-ins don't put them back on the groups' lists, so no app lets them in.
  #[tokio::test]
  async fn somebody_removed_stays_out_while_still_in_the_space() {
    let app = app!();
    let scene = scene(&app).await;
    for group in [&scene.space_group, &scene.workspace_group] {
      let removed = app
        .delete(&scene.alice, &member_path(group, &scene.carol_id))
        .await;
      assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
    }
    // Signs in again, and asks for the groups as an app does for its calendars.
    user_id(&app, &scene.carol).await;
    app.put(&scene.carol, "/workspace/members-group", json!({})).await;
    let carol_device = register_device(&app, &scene.carol).await;
    for group in [&scene.space_group, &scene.workspace_group] {
      assert!(!is_member(&app, group, &scene.carol_id).await);
      let self_add = app
        .post(
          &scene.carol,
          &format!("/conversations/{group}/mls/messages"),
          proposal(&carol_device),
        )
        .await;
      assert_eq!(self_add.status, StatusCode::NOT_FOUND, "{}", self_add.body);
    }
    app.stop().await;
  }
}

mod refused {
  use super::*;

  /// An ordinary member, a channel admin, a space admin, a guest and an outsider: neither the
  /// check nor the removal, and nobody loses the membership.
  #[tokio::test]
  async fn who_does_not_manage_users_removes_nobody() {
    let app = app!();
    let scene = scene(&app).await;
    let alice_id = user_id(&app, &scene.alice).await;
    // Carol is the admin of her own channel: that counts for nothing here.
    let space = space_of(&app, &scene.space_group).await;
    create_channel(&app, &scene.carol, &space, "carols", "public").await;

    for (user, group, expected) in [
      (&scene.carol, &scene.space_group, StatusCode::FORBIDDEN),
      (&scene.carol, &scene.workspace_group, StatusCode::FORBIDDEN),
      (&scene.dave, &scene.space_group, StatusCode::FORBIDDEN),
      (&scene.dave, &scene.workspace_group, StatusCode::FORBIDDEN),
      (&scene.eve, &scene.workspace_group, StatusCode::FORBIDDEN),
      // Not in the group: it isn't there for them.
      (&scene.eve, &scene.space_group, StatusCode::NOT_FOUND),
      (&scene.gina, &scene.space_group, StatusCode::NOT_FOUND),
      (&scene.gina, &scene.workspace_group, StatusCode::NOT_FOUND),
    ] {
      let checked = app.get(user, &check_path(group, &alice_id)).await;
      assert_eq!(checked.status, expected, "{}: {}", user.username, checked.body);
      let removed = app.delete(user, &member_path(group, &alice_id)).await;
      assert_eq!(removed.status, expected, "{}: {}", user.username, removed.body);
    }
    for (user, group) in [
      (&scene.eve, &scene.space_group),
      (&scene.gina, &scene.space_group),
      (&scene.gina, &scene.workspace_group),
    ] {
      let device = register_device(&app, user).await;
      let posted = app
        .post(
          user,
          &format!("/conversations/{group}/mls/messages"),
          proposal(&device),
        )
        .await;
      assert_eq!(posted.status, StatusCode::NOT_FOUND, "{}", posted.body);
    }
    for group in [&scene.space_group, &scene.workspace_group] {
      assert!(is_member(&app, group, &alice_id).await);
    }
    app.stop().await;
  }

  /// The rank rule of every action on an account: an admin takes out neither an owner nor another
  /// admin, an owner takes out an admin. A retry finds nobody to remove and succeeds, also for an
  /// admin and once the account is deleted.
  #[tokio::test]
  async fn only_owners_take_admins_and_owners_out() {
    let app = app!();
    let scene = scene(&app).await;
    let frank = TestUser::new("frank", &["admin"]);
    let frank_id = user_id(&app, &frank).await;
    let alice_id = user_id(&app, &scene.alice).await;
    let space = space_of(&app, &scene.space_group).await;
    add_space_member(&app, &scene.alice, &space, &frank_id, "member").await;

    for group in [&scene.space_group, &scene.workspace_group] {
      for target in [&alice_id, &frank_id] {
        let checked = app.get(&scene.bob, &check_path(group, target)).await;
        assert_eq!(checked.status, StatusCode::FORBIDDEN, "{}", checked.body);
        let removed = app.delete(&scene.bob, &member_path(group, target)).await;
        assert_eq!(removed.status, StatusCode::FORBIDDEN, "{}", removed.body);
        assert!(is_member(&app, group, target).await);
      }
      let checked = app.get(&scene.alice, &check_path(group, &frank_id)).await;
      assert_eq!(checked.status, StatusCode::NO_CONTENT, "{}", checked.body);
      let removed = app.delete(&scene.alice, &member_path(group, &frank_id)).await;
      assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
      assert!(!is_member(&app, group, &frank_id).await);
      let again = app.delete(&scene.bob, &member_path(group, &frank_id)).await;
      assert_eq!(again.status, StatusCode::NO_CONTENT, "{}", again.body);
    }
    let deleted = app
      .delete(&scene.alice, &format!("/admin/users/{frank_id}"))
      .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    for by in [&scene.alice, &scene.bob] {
      let again = app
        .delete(by, &member_path(&scene.workspace_group, &frank_id))
        .await;
      assert_eq!(again.status, StatusCode::NO_CONTENT, "{}", again.body);
    }
    app.stop().await;
  }

  /// Nobody leaves a members group by itself: it follows the space and the account. The rest of a
  /// group stays closed to an admin outside it.
  #[tokio::test]
  async fn leaving_and_everything_but_a_removal_stay_refused() {
    let app = app!();
    let scene = scene(&app).await;
    let left = app
      .delete(&scene.carol, &member_path(&scene.space_group, &scene.carol_id))
      .await;
    assert_eq!(
      (left.status, left.error_code()),
      (StatusCode::BAD_REQUEST, "not_a_channel")
    );

    let group = &scene.space_group;
    let device = register_device(&app, &scene.bob).await;
    for path in ["", "/mls", "/mls/group-info"] {
      let read = app
        .get(&scene.bob, &format!("/conversations/{group}{path}"))
        .await;
      assert_eq!(read.status, StatusCode::NOT_FOUND, "{path}: {}", read.body);
    }
    let mut application = proposal(&device);
    application["kind"] = json!("application");
    let posted = app
      .post(
        &scene.bob,
        &format!("/conversations/{group}/mls/messages"),
        application,
      )
      .await;
    assert_eq!(posted.status, StatusCode::FORBIDDEN, "{}", posted.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn direct_messages_are_still_no_channels() {
    let app = app!();
    let scene = scene(&app).await;
    let eve_id = user_id(&app, &scene.eve).await;
    let dm = app
      .post(&scene.alice, "/dms", json!({"user_id": scene.carol_id}))
      .await
      .id();
    let group_dm = app
      .post(
        &scene.alice,
        "/group-dms",
        json!({"user_ids": [scene.carol_id, eve_id]}),
      )
      .await
      .id();
    for conversation in [&dm, &group_dm] {
      let checked = app
        .get(&scene.alice, &check_path(conversation, &scene.carol_id))
        .await;
      assert_eq!(
        (checked.status, checked.error_code()),
        (StatusCode::BAD_REQUEST, "not_a_channel")
      );
      let removed = app
        .delete(&scene.alice, &member_path(conversation, &scene.carol_id))
        .await;
      assert_eq!(
        (removed.status, removed.error_code()),
        (StatusCode::BAD_REQUEST, "not_a_channel")
      );
      // An admin who isn't in it doesn't learn that it exists.
      let outside = app
        .get(&scene.bob, &check_path(conversation, &scene.carol_id))
        .await;
      assert_eq!(outside.status, StatusCode::NOT_FOUND, "{}", outside.body);
      assert!(is_member(&app, conversation, &scene.carol_id).await);
    }
    app.stop().await;
  }
}

async fn scene(app: &TestApp) -> Scene {
  let (alice, carol, dave, gina, eve, bob) = (
    owner(),
    member("carol"),
    member("dave"),
    guest("gina"),
    member("eve"),
    admin(),
  );
  let space = create_space(app, &alice, "Team", "invite_only").await;
  let carol_id = user_id(app, &carol).await;
  for (user, role) in [(&carol, "member"), (&dave, "space_admin"), (&gina, "guest")] {
    let id = user_id(app, user).await;
    add_space_member(app, &alice, &space, &id, role).await;
  }
  user_id(app, &eve).await;
  user_id(app, &bob).await;
  let group = |path: String| {
    let alice = &alice;
    async move {
      let made = app.put(alice, &path, json!({})).await;
      assert_eq!(made.status, StatusCode::OK, "{}", made.body);
      made.body["conversation_id"].as_str().unwrap().to_owned()
    }
  };
  Scene {
    space_group: group(format!("/spaces/{space}/members-group")).await,
    workspace_group: group("/workspace/members-group".into()).await,
    alice,
    carol,
    dave,
    gina,
    eve,
    bob,
    carol_id,
  }
}

async fn conversations_of(app: &TestApp, by: &TestUser, user: &str) -> Vec<String> {
  let reply = app.get(by, &format!("/admin/conversations?user_id={user}")).await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["conversations"]
    .as_array()
    .unwrap()
    .iter()
    .map(|conversation| conversation["id"].as_str().unwrap().to_owned())
    .collect()
}

async fn is_member(app: &TestApp, conversation: &str, user: &str) -> bool {
  count(
    app,
    &format!("SELECT count(*) FROM memberships WHERE conversation_id = {conversation} AND user_id = {user}"),
  )
  .await
    > 0
}

async fn system_events(app: &TestApp, conversation: &str) -> i64 {
  count(
    app,
    &format!("SELECT count(*) FROM system_events WHERE conversation_id = {conversation}"),
  )
  .await
}

async fn space_of(app: &TestApp, conversation: &str) -> String {
  count(
    app,
    &format!("SELECT space_id FROM conversations WHERE id = {conversation}"),
  )
  .await
  .to_string()
}

async fn count(app: &TestApp, query: &str) -> i64 {
  teamcraft_db::testing::sqlx::query_scalar(teamcraft_db::testing::sqlx::AssertSqlSafe(query.to_owned()))
    .fetch_one(app.sql_pool())
    .await
    .unwrap()
}

/// Puts somebody outside a group, for an admin who acts from there.
async fn take_off_list(app: &TestApp, conversation: &str, user: &str) {
  teamcraft_db::testing::sqlx::query(teamcraft_db::testing::sqlx::AssertSqlSafe(format!(
    "DELETE FROM memberships WHERE conversation_id = {conversation} AND user_id = {user}"
  )))
  .execute(app.sql_pool())
  .await
  .unwrap();
}

fn check_path(conversation: &str, user: &str) -> String {
  format!("/conversations/{conversation}/members/{user}/removal")
}

fn member_path(conversation: &str, user: &str) -> String {
  format!("/conversations/{conversation}/members/{user}")
}

fn proposal(device: &str) -> serde_json::Value {
  let payload = base64::engine::general_purpose::STANDARD.encode("signed change");
  json!({"device_id": device, "epoch": 0, "kind": "proposal", "payload": payload})
}
