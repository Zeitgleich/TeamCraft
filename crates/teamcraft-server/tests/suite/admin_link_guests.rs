//! The admin user list leaves out one-time guests of meeting links (docs/admin.md §3.2): they never
//! had an account. Everybody else with an account stays listed.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use common::*;
use teamcraft_db::testing::sqlx;
use teamcraft_server::testing::{Reply, TestApp, TestUser};

/// IDs far below what the server generates, so the seeded rows come first in the list's order.
const LINK_ACTIVE: i64 = 1_001;
const LINK_DEACTIVATED: i64 = 1_002;
const LOCAL_GUEST: i64 = 1_003;
const IDP_GUEST: i64 = 1_004;
const INVITED_GUEST: i64 = 1_005;
const DEACTIVATED_MEMBER: i64 = 1_006;
const TOMBSTONE: i64 = 1_007;
const LINK_ISSUER: &str = "teamcraft-meeting-guest";

macro_rules! app {
  () => {
    match TestApp::start().await {
      Some(app) => app,
      None => return,
    }
  };
}

#[tokio::test]
async fn link_guests_are_not_listed_as_people() {
  let app = app!();
  let admin = admin();
  seed(&app).await;

  let listed = ids(&app.get(&admin, "/admin/users?kind=people&query=Zed").await);
  assert_eq!(
    listed,
    [
      LOCAL_GUEST,
      IDP_GUEST,
      INVITED_GUEST,
      DEACTIVATED_MEMBER,
      TOMBSTONE
    ],
    "a link guest is no person of the list; accounts, a deactivated member and a tombstone are"
  );

  // Without a search the admin is listed too, still without the link guests.
  let everybody = ids(&app.get(&admin, "/admin/users?kind=people").await);
  assert!(!everybody.contains(&LINK_ACTIVE) && !everybody.contains(&LINK_DEACTIVATED));
  assert!(everybody.contains(&LOCAL_GUEST) && everybody.contains(&TOMBSTONE));

  // The console's search looks through accounts of every kind, but not through link guests.
  let found = ids(&app.get(&admin, "/admin/users?kind=accounts&query=Zed").await);
  assert_eq!(found, listed);

  // No kind asked for: the plain list stays complete.
  let all = ids(&app.get(&admin, "/admin/users?query=Zed").await);
  assert_eq!(all.len(), 7);
}

#[tokio::test]
async fn link_guests_still_resolve_by_id() {
  let app = app!();
  let admin = admin();
  seed(&app).await;

  for kind in ["people", "accounts"] {
    let reply = app
      .get(
        &admin,
        &format!("/admin/users?kind={kind}&status=all&ids={LINK_ACTIVE},{LINK_DEACTIVATED}"),
      )
      .await;
    assert_eq!(ids(&reply), [LINK_ACTIVE, LINK_DEACTIVATED], "kind={kind}");
  }
}

#[tokio::test]
async fn paging_skips_hidden_rows_without_short_pages() {
  let app = app!();
  let admin = admin();
  seed(&app).await;

  let first = app
    .get(&admin, "/admin/users?kind=people&query=Zed&limit=2")
    .await;
  assert_eq!(ids(&first), [LOCAL_GUEST, IDP_GUEST]);
  assert_eq!(first.body["has_more"], true);
  let second = app
    .get(
      &admin,
      &format!("/admin/users?kind=people&query=Zed&limit=2&after={IDP_GUEST}"),
    )
    .await;
  assert_eq!(ids(&second), [INVITED_GUEST, DEACTIVATED_MEMBER]);
  assert_eq!(second.body["has_more"], true);
  let third = app
    .get(
      &admin,
      &format!("/admin/users?kind=people&query=Zed&limit=2&after={DEACTIVATED_MEMBER}"),
    )
    .await;
  assert_eq!(ids(&third), [TOMBSTONE]);
  assert_eq!(third.body["has_more"], false);
}

fn ids(reply: &Reply) -> Vec<i64> {
  assert!(reply.status.is_success(), "{}", reply.body);
  reply.body["users"]
    .as_array()
    .unwrap()
    .iter()
    .map(|user| {
      user["id"]
        .as_str()
        .map_or_else(|| user["id"].as_i64().unwrap(), |id| id.parse().unwrap())
    })
    .collect()
}

/// Seeds the accounts the list has to tell apart, all named "Zed ...", and makes sure the admin
/// exists as an account.
async fn seed(app: &TestApp) {
  let admin: TestUser = admin();
  user_id(app, &admin).await;
  let rows: [(i64, &str, &str, &str, bool, bool, bool); 7] = [
    // (id, issuer, kind, name, is_deactivated, is_deleted, is_awaiting_sign_in)
    (
      LINK_ACTIVE,
      LINK_ISSUER,
      "guest",
      "Zed Link Active",
      false,
      false,
      false,
    ),
    (
      LINK_DEACTIVATED,
      LINK_ISSUER,
      "guest",
      "Zed Link Over",
      true,
      false,
      false,
    ),
    (
      LOCAL_GUEST,
      "teamcraft-local",
      "guest",
      "Zed Local Guest",
      false,
      false,
      false,
    ),
    (
      IDP_GUEST,
      "https://idp.example.com",
      "guest",
      "Zed Provider Guest",
      false,
      false,
      false,
    ),
    (
      INVITED_GUEST,
      "https://idp.example.com",
      "guest",
      "Zed Invited Guest",
      false,
      false,
      true,
    ),
    (
      DEACTIVATED_MEMBER,
      "https://idp.example.com",
      "member",
      "Zed Former Member",
      true,
      false,
      false,
    ),
    (
      TOMBSTONE,
      "deleted:1007:teamcraft-meeting-guest",
      "guest",
      "Zed Deleted",
      true,
      true,
      false,
    ),
  ];
  for (id, issuer, kind, name, is_deactivated, is_deleted, is_awaiting) in rows {
    sqlx::query(sqlx::AssertSqlSafe(
      "INSERT INTO users (id, oidc_issuer, oidc_subject, display_name, kind, deactivated_at, deleted_at,
                          awaiting_first_sign_in_since)
       VALUES ($1, $2, $3, $4, $5,
               CASE WHEN $6 THEN now() END, CASE WHEN $7 THEN now() END, CASE WHEN $8 THEN now() END)",
    ))
    .bind(id)
    .bind(issuer)
    .bind(format!("subject-{id}"))
    .bind(name)
    .bind(kind)
    .bind(is_deactivated)
    .bind(is_deleted)
    .bind(is_awaiting)
    .execute(app.sql_pool())
    .await
    .unwrap();
  }
}
