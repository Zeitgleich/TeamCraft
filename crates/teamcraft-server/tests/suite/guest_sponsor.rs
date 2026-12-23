//! Guests and open guest invitations get a new sponsor when theirs leaves (admin.md §3.2.2, #212).
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::Arc;
use std::time::Duration as StdDuration;

use common::*;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_proto::GatewayEvent;
use teamcraft_server::testing::{FakeMailer, TestApp, TestUser};
use time::{Duration, OffsetDateTime};

macro_rules! app {
  () => {
    match TestApp::start().await {
      Some(app) => app,
      None => return,
    }
  };
}

/// `alice` (owner) made a space; `carol`, a space admin there, sponsors the guest `ext` and an open
/// invitation; `dave` is another space admin, `mia` a plain member.
struct Scene {
  space: String,
  carol_id: String,
  dave_id: String,
  mia_id: String,
  ext_id: String,
  expires_at: i64,
}

mod who {
  use super::*;

  #[tokio::test]
  async fn only_those_who_manage_the_members_hand_guests_over() {
    let app = app!();
    let scene = scene(&app).await;
    let outsider = member("olga");
    user_id(&app, &outsider).await;
    let request = all_of(&scene.carol_id, &scene.dave_id);
    for (who, user, status) in [
      ("a guest", guest("ext"), StatusCode::FORBIDDEN),
      ("a plain member", member("mia"), StatusCode::FORBIDDEN),
      ("somebody outside", outsider, StatusCode::NOT_FOUND),
    ] {
      let reply = app.post(&user, &handover_path(&scene), request.clone()).await;
      assert_eq!(reply.status, status, "{who}: {}", reply.body);
      let reply = app.get(&user, &candidates_path(&scene)).await;
      assert_eq!(reply.status, status, "{who}: {}", reply.body);
    }
    assert_eq!(sponsor_of(&app, &scene, &scene.ext_id).await, scene.carol_id);

    // A space admin, a workspace admin outside the space and the owner may.
    for (who, user, to) in [
      ("a space admin", member("carol"), &scene.dave_id),
      ("a workspace admin", admin(), &scene.carol_id),
      ("the owner", owner(), &scene.dave_id),
    ] {
      let from = sponsor_of(&app, &scene, &scene.ext_id).await;
      let reply = app.post(&user, &handover_path(&scene), all_of(&from, to)).await;
      assert_eq!(reply.status, StatusCode::OK, "{who}: {}", reply.body);
      assert_eq!(&sponsor_of(&app, &scene, &scene.ext_id).await, to, "{who}");
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn a_sponsor_who_no_longer_manages_the_space_may_not_pass_guests_on() {
    let app = app!();
    let scene = scene(&app).await;
    demote(&app, &scene, &scene.carol_id).await;
    let reply = app
      .post(
        &member("carol"),
        &handover_path(&scene),
        all_of(&scene.carol_id, &scene.dave_id),
      )
      .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn the_new_sponsor_must_be_an_active_member_who_may_invite_guests() {
    let app = app!();
    let scene = scene(&app).await;
    let outsider = member("olga");
    let outsider_id = user_id(&app, &outsider).await;
    let other_guest = user_id(&app, &guest("other")).await;
    add_space_member(&app, &owner(), &scene.space, &other_guest, "guest").await;
    // A member account that is a guest in this space only.
    let gast = user_id(&app, &member("gast")).await;
    add_space_member(&app, &owner(), &scene.space, &gast, "guest").await;
    let gone = user_id(&app, &member("gone")).await;
    add_space_member(&app, &owner(), &scene.space, &gone, "space_admin").await;
    deactivate(&app, &gone).await;

    let listed = app.get(&owner(), &candidates_path(&scene)).await;
    let offered: Vec<&str> = listed.body["candidates"]
      .as_array()
      .unwrap()
      .iter()
      .map(|candidate| candidate["user_id"].as_str().unwrap())
      .collect();
    for (who, user) in [
      ("a guest", &other_guest),
      ("a guest of this space", &gast),
      ("somebody outside the space", &outsider_id),
      ("a deactivated space admin", &gone),
      ("a member without the permission", &scene.mia_id),
      ("nobody", &"1".to_owned()),
    ] {
      assert!(!offered.contains(&user.as_str()), "{who}: {}", listed.body);
      for request in [
        all_of(&scene.carol_id, user),
        selected(user, &[(&scene.ext_id, Some(&scene.carol_id))]),
      ] {
        let reply = app.post(&owner(), &handover_path(&scene), request).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{who}: {}", reply.body);
        assert_eq!(reply.body["error_code"], "cannot_sponsor_guests", "{who}");
      }
    }
    assert!(offered.contains(&scene.dave_id.as_str()), "{}", listed.body);
    assert_eq!(sponsor_of(&app, &scene, &scene.ext_id).await, scene.carol_id);
    app.stop().await;
  }

  #[tokio::test]
  async fn malformed_requests_are_refused() {
    let app = app!();
    let scene = scene(&app).await;
    let twice = [
      (scene.ext_id.as_str(), Some(scene.carol_id.as_str())),
      (scene.ext_id.as_str(), Some(scene.carol_id.as_str())),
    ];
    let ids: Vec<String> = (1..=201).map(|n: u32| n.to_string()).collect();
    let many: Vec<(&str, Option<&str>)> = ids.iter().map(|id| (id.as_str(), None)).collect();
    for (what, request) in [
      ("to the same person", all_of(&scene.carol_id, &scene.carol_id)),
      ("nobody named", selected(&scene.dave_id, &[])),
      ("twice the same", selected(&scene.dave_id, &twice)),
      ("too many", selected(&scene.dave_id, &many)),
      (
        "a selection from the future",
        json!({"sponsor_user_id": scene.dave_id, "selection": {"kind": "by_domain"}}),
      ),
    ] {
      let reply = app.post(&owner(), &handover_path(&scene), request).await;
      assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{what}: {}", reply.body);
    }
    app.stop().await;
  }
}

mod handover {
  use super::*;

  #[tokio::test]
  async fn guests_and_open_invitations_follow_and_no_expiry_moves() {
    let app = app!();
    let scene = scene(&app).await;
    let reply = app
      .post(
        &owner(),
        &handover_path(&scene),
        all_of(&scene.carol_id, &scene.dave_id),
      )
      .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body, json!({"guest_count": 1, "invitation_count": 1}));
    let guest = member_entry(&app, &scene, &scene.ext_id).await;
    assert_eq!(guest["sponsor_user_id"], scene.dave_id);
    assert_eq!(guest["expires_at"], scene.expires_at);

    // Carol's account goes; her invitation is Dave's now and still lets the guest in.
    deactivate(&app, &scene.carol_id).await;
    let invited = guest_with_mail();
    assert_eq!(app.get(&invited, "/spaces").await.status, StatusCode::OK);
    let invited_id = user_id(&app, &invited).await;
    assert_eq!(sponsor_of(&app, &scene, &invited_id).await, scene.dave_id);

    let audit = app.get(&admin(), "/admin/audit").await.body.to_string();
    assert!(audit.contains("guest_sponsor_changed"), "{audit}");
    app.stop().await;
  }

  /// There is no number of guests a sponsor may have; the limit is how far they may extend. A new
  /// sponsor who doesn't manage the space gets no further than the old one.
  #[tokio::test]
  async fn the_new_sponsor_keeps_to_the_sponsors_limit() {
    let app = app!();
    let scene = scene(&app).await;
    hand_over_all(&app, &scene, &scene.carol_id, &scene.dave_id).await;
    demote(&app, &scene, &scene.dave_id).await;
    let path = format!("/spaces/{}/guests/{}/extend", scene.space, scene.ext_id);
    let in_days = |days| (OffsetDateTime::now_utc() + Duration::days(days)).unix_timestamp() * 1000;
    let dave = member("dave");
    let reply = app.post(&dave, &path, json!({"expires_at": in_days(200)})).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    let reply = app.post(&dave, &path, json!({"expires_at": in_days(60)})).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    // The old sponsor, a plain member now, can't any more.
    demote(&app, &scene, &scene.carol_id).await;
    let reply = app
      .post(&member("carol"), &path, json!({"expires_at": in_days(90)}))
      .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);
    app.stop().await;
  }

  #[tokio::test]
  async fn a_retry_after_a_lost_answer_changes_and_tells_nothing_twice() {
    let app = app!();
    let scene = scene(&app).await;
    let chosen = selected(&scene.dave_id, &[(&scene.ext_id, Some(&scene.carol_id))]);
    for request in [all_of(&scene.carol_id, &scene.dave_id), chosen] {
      app.post(&owner(), &handover_path(&scene), request.clone()).await;
      let again = app.post(&owner(), &handover_path(&scene), request).await;
      assert_eq!(again.status, StatusCode::OK, "{}", again.body);
      assert_eq!(again.body, json!({"guest_count": 0, "invitation_count": 0}));
    }
    let audit = app.get(&admin(), "/admin/audit").await.body.to_string();
    assert_eq!(audit.matches("guest_sponsor_changed").count(), 1, "{audit}");
    app.stop().await;
  }

  #[tokio::test]
  async fn of_two_admins_one_wins_and_the_other_is_told() {
    let app = app!();
    let scene = scene(&app).await;
    let erin_id = user_id(&app, &member("erin")).await;
    add_space_member(&app, &owner(), &scene.space, &erin_id, "space_admin").await;

    let (owner, admin) = (owner(), admin());
    let path = handover_path(&scene);
    let (to_dave, to_erin) = tokio::join!(
      app.post(&owner, &path, all_of(&scene.carol_id, &scene.dave_id)),
      app.post(&admin, &path, all_of(&scene.carol_id, &erin_id)),
    );
    let (winner, loser) = if to_dave.status == StatusCode::OK {
      (&scene.dave_id, to_erin)
    } else {
      assert_eq!(to_erin.status, StatusCode::OK, "{}", to_erin.body);
      (&erin_id, to_dave)
    };
    assert_eq!(loser.status, StatusCode::CONFLICT, "{}", loser.body);
    assert_eq!(loser.body["error_code"], "guest_sponsor_changed");
    assert_eq!(&sponsor_of(&app, &scene, &scene.ext_id).await, winner);
    app.stop().await;
  }

  /// One stale guest in the list refuses all of it.
  #[tokio::test]
  async fn chosen_guests_change_together_or_not_at_all() {
    let app = app!();
    let scene = scene(&app).await;
    let second = user_id(&app, &guest("second")).await;
    add_space_member(&app, &owner(), &scene.space, &second, "guest").await;
    let owner_id = user_id(&app, &owner()).await;
    let stale = selected(
      &scene.dave_id,
      &[
        (&scene.ext_id, Some(&scene.carol_id)),
        (&second, Some(&scene.carol_id)),
      ],
    );
    let reply = app.post(&owner(), &handover_path(&scene), stale).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);
    assert_eq!(sponsor_of(&app, &scene, &scene.ext_id).await, scene.carol_id);

    // A member isn't a guest, whatever the list says.
    let not_a_guest = selected(&scene.dave_id, &[(&scene.mia_id, None)]);
    let reply = app.post(&owner(), &handover_path(&scene), not_a_guest).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.body);

    let fresh = selected(
      &scene.dave_id,
      &[(&scene.ext_id, Some(&scene.carol_id)), (&second, Some(&owner_id))],
    );
    let reply = app.post(&owner(), &handover_path(&scene), fresh).await;
    assert_eq!(reply.body, json!({"guest_count": 2, "invitation_count": 0}));
    app.stop().await;
  }
}

mod overview {
  use super::*;

  const GONE: &str = "/admin/guest-sponsorships";

  #[tokio::test]
  async fn a_sponsors_guests_are_listed_before_they_go_and_unsponsored_after() {
    let app = app!();
    let scene = scene(&app).await;
    let of_carol = format!("{GONE}?sponsor_id={}", scene.carol_id);
    for user in [member("mia"), member("carol"), guest("ext")] {
      for path in [GONE, &of_carol] {
        assert_eq!(app.get(&user, path).await.status, StatusCode::FORBIDDEN);
      }
    }
    let nothing = app.get(&admin(), GONE).await;
    assert_eq!(nothing.body["sponsorships"], json!([]), "{}", nothing.body);
    let before = app.get(&admin(), &of_carol).await;
    let entry = &before.body["sponsorships"][0];
    assert_eq!(entry["space_id"], scene.space, "{}", before.body);
    assert_eq!(entry["guest_count"], 1);
    assert_eq!(entry["invitation_count"], 1);
    assert_eq!(entry["can_hand_over"], true);

    // As the identity provider does it: nobody was asked. Nothing is extended or removed.
    deactivate(&app, &scene.carol_id).await;
    let after = app.get(&admin(), GONE).await;
    let entry = &after.body["sponsorships"][0];
    assert_eq!(entry["sponsor"]["id"], scene.carol_id, "{}", after.body);
    assert_eq!(entry["guest_count"], 1);
    assert_eq!(entry["invitation_count"], 1);
    let guest = member_entry(&app, &scene, &scene.ext_id).await;
    assert_eq!(guest["expires_at"], scene.expires_at);
    let filtered = app.get(&admin(), "/admin/guests?filter=no_sponsor").await;
    assert_eq!(filtered.body["guests"][0]["user"]["id"], scene.ext_id);

    hand_over_all(&app, &scene, &scene.carol_id, &scene.dave_id).await;
    let solved = app.get(&admin(), GONE).await;
    assert_eq!(solved.body["sponsorships"], json!([]), "{}", solved.body);
    app.stop().await;
  }

  /// A deleted account and a guest nobody was ever named for.
  #[tokio::test]
  async fn deleted_and_missing_sponsors_can_be_replaced() {
    let app = app!();
    let scene = scene(&app).await;
    let reply = app
      .delete(&owner(), &format!("/admin/users/{}", scene.carol_id))
      .await;
    assert!(reply.status.is_success(), "{}", reply.body);
    let nobodys = user_id(&app, &guest("nobodys")).await;
    add_space_member(&app, &owner(), &scene.space, &nobodys, "guest").await;
    teamcraft_db::testing::sqlx::query("UPDATE space_members SET sponsor_user_id = NULL WHERE user_id = $1")
      .bind(nobodys.parse::<i64>().unwrap())
      .execute(app.sql_pool())
      .await
      .unwrap();

    let gone = app.get(&admin(), GONE).await;
    assert_eq!(
      gone.body["sponsorships"].as_array().unwrap().len(),
      2,
      "{}",
      gone.body
    );
    hand_over_all(&app, &scene, &scene.carol_id, &scene.dave_id).await;
    let unsponsored = json!({"sponsor_user_id": scene.dave_id, "selection": {"kind": "all_of"}});
    let reply = app.post(&admin(), &handover_path(&scene), unsponsored).await;
    assert_eq!(reply.body, json!({"guest_count": 1, "invitation_count": 0}));
    assert_eq!(app.get(&admin(), GONE).await.body["sponsorships"], json!([]));
    app.stop().await;
  }
}

mod telling {
  use super::*;

  #[tokio::test]
  async fn the_new_sponsor_is_told_until_they_close_the_notice() {
    let app = app!();
    let scene = scene(&app).await;
    let dave = member("dave");
    let device = register_device(&app, &dave).await;
    let mut socket = ws::connect(&app, &dave, &device).await;
    ws::events(&mut socket, StdDuration::from_millis(200)).await;
    let news = |body: &Value| body["new_sponsorships"].clone();
    assert_eq!(news(&app.get(&dave, "/guests/expiring").await.body), Value::Null);

    hand_over_all(&app, &scene, &scene.carol_id, &scene.dave_id).await;
    let events = ws::events(&mut socket, StdDuration::from_millis(400)).await;
    assert!(
      events
        .iter()
        .any(|event| matches!(event, GatewayEvent::GuestTermsUpdate))
    );
    let told = news(&app.get(&dave, "/guests/expiring").await.body);
    assert_eq!(told[0]["space_id"], scene.space, "{told}");
    assert_eq!(told[0]["guest_count"], 1);
    assert_eq!(told[0]["invitation_count"], 1);
    for other in [member("carol"), member("mia"), guest("ext")] {
      let reply = app.get(&other, "/guests/expiring").await;
      assert_eq!(news(&reply.body), Value::Null, "{}", reply.body);
    }

    let acknowledge = "/guests/new-sponsorships/acknowledge";
    let at = told[0]["handed_over_at"].as_i64().unwrap();
    // What came after what the app showed still stands.
    app.post(&dave, acknowledge, json!({"through": at - 1})).await;
    assert_ne!(news(&app.get(&dave, "/guests/expiring").await.body), Value::Null);
    let reply = app.post(&dave, acknowledge, json!({"through": at})).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
    assert_eq!(news(&app.get(&dave, "/guests/expiring").await.body), Value::Null);
    app.stop().await;
  }

  #[tokio::test]
  async fn one_mail_without_names_and_none_for_taking_guests_oneself() {
    let mailer = Arc::new(FakeMailer::default());
    let Some(app) = TestApp::start_with_mailer(
      |settings| settings.mail.public_base_url = "https://chat.example.com".into(),
      mailer.clone(),
    )
    .await
    else {
      return;
    };
    let scene = scene(&app).await;
    let dave = member("dave").with_email("dave@example.com", true);
    app.get(&dave, "/spaces").await;
    let mails = || {
      mailer
        .sent()
        .into_iter()
        .filter(|mail| mail.to_address == "dave@example.com")
        .collect::<Vec<_>>()
    };

    let own = app
      .post(
        &dave,
        &handover_path(&scene),
        all_of(&scene.carol_id, &scene.dave_id),
      )
      .await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.body);
    assert_eq!(
      app.get(&dave, "/guests/expiring").await.body["new_sponsorships"],
      Value::Null,
      "their own doing"
    );
    hand_over_all(&app, &scene, &scene.dave_id, &scene.carol_id).await;
    hand_over_all(&app, &scene, &scene.carol_id, &scene.dave_id).await;
    for _ in 0..100 {
      if !mails().is_empty() {
        break;
      }
      tokio::time::sleep(StdDuration::from_millis(20)).await;
    }
    let sent = mails();
    assert_eq!(sent.len(), 1, "only the handover somebody else made");
    assert!(sent[0].text.contains("https://chat.example.com"));
    assert!(!sent[0].text.contains("Client"), "{}", sent[0].text);
    app.stop().await;
  }
}

async fn scene(app: &TestApp) -> Scene {
  let alice = owner();
  let carol = member("carol");
  let space = create_space(app, &alice, "Client", "invite_only").await;
  let mut ids = Vec::new();
  for (name, role) in [
    ("carol", "space_admin"),
    ("dave", "space_admin"),
    ("mia", "member"),
  ] {
    let id = user_id(app, &member(name)).await;
    add_space_member(app, &alice, &space, &id, role).await;
    ids.push(id);
  }
  let ext_id = user_id(app, &guest("ext")).await;
  let expires_at = (OffsetDateTime::now_utc() + Duration::days(30)).unix_timestamp() * 1000;
  let reply = app
    .post(
      &carol,
      &format!("/spaces/{space}/members"),
      json!({"user_id": ext_id, "role": "guest", "expires_at": expires_at}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
  let reply = app
    .post(
      &carol,
      &format!("/spaces/{space}/invites"),
      json!({"email": "invited@example.com", "role": "guest"}),
    )
    .await;
  assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
  let [carol_id, dave_id, mia_id] = ids.try_into().unwrap();
  Scene {
    space,
    carol_id,
    dave_id,
    mia_id,
    ext_id,
    expires_at,
  }
}

fn guest_with_mail() -> TestUser {
  guest("invited").with_email("invited@example.com", true)
}

fn handover_path(scene: &Scene) -> String {
  format!("/spaces/{}/guests/sponsor", scene.space)
}

fn candidates_path(scene: &Scene) -> String {
  format!("/spaces/{}/guests/sponsors", scene.space)
}

fn all_of(from: &str, to: &str) -> Value {
  json!({"sponsor_user_id": to, "selection": {"kind": "all_of", "sponsor_user_id": from}})
}

fn selected(to: &str, guests: &[(&str, Option<&str>)]) -> Value {
  let guests: Vec<Value> = guests
    .iter()
    .map(|(guest, sponsor)| json!({"user_id": guest, "sponsor_user_id": sponsor}))
    .collect();
  json!({"sponsor_user_id": to, "selection": {"kind": "selected", "guests": guests}})
}

async fn hand_over_all(app: &TestApp, scene: &Scene, from: &str, to: &str) {
  let reply = app.post(&owner(), &handover_path(scene), all_of(from, to)).await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
}

async fn member_entry(app: &TestApp, scene: &Scene, user: &str) -> Value {
  let reply = app
    .get(&owner(), &format!("/spaces/{}/members", scene.space))
    .await;
  reply.body["members"]
    .as_array()
    .unwrap()
    .iter()
    .find(|member| member["user"]["id"] == user)
    .cloned()
    .unwrap_or_else(|| panic!("not in the space: {}", reply.body))
}

async fn sponsor_of(app: &TestApp, scene: &Scene, user: &str) -> String {
  let entry = member_entry(app, scene, user).await;
  entry["sponsor_user_id"].as_str().unwrap().to_owned()
}

async fn demote(app: &TestApp, scene: &Scene, user: &str) {
  let path = format!("/spaces/{}/members/{user}", scene.space);
  let reply = app.patch(&owner(), &path, json!({"role": "member"})).await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
}

async fn deactivate(app: &TestApp, user: &str) {
  let reply = app
    .post(&owner(), &format!("/admin/users/{user}/deactivate"), json!({}))
    .await;
  assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
}
