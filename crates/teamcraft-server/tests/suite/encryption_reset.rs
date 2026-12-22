//! Resetting a person's encryption (e2ee.md §6.7) against a real server and Postgres: who may do
//! it, that every step can be repeated, and that old devices and old sign-ins stay out.
#![cfg(feature = "integration")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::*;
use rand_core::OsRng;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use teamcraft_crypto::identity::{DeviceKeyPair, IdentityKeyPair, SignedDeviceCertificate};
use teamcraft_crypto::ids::{DeviceId as CryptoDeviceId, UserId as CryptoUserId};
use teamcraft_crypto::workspace::{WorkspaceLog, sign_log_entry};
use teamcraft_proto::IDENTITY_RESET_FORMAT;
use teamcraft_server::testing::{Reply, TestApp, TestUser};

const RESET: &str = "000102030405060708090a0b0c0d0e0f";
const OTHER_RESET: &str = "ff0102030405060708090a0b0c0d0e0f";

macro_rules! app {
  () => {
    match TestApp::start().await {
      Some(app) => app,
      None => return,
    }
  };
}

mod permissions {
  use super::*;

  #[tokio::test]
  async fn members_and_guests_reset_nobody() {
    let app = app!();
    let carol = person(&app, member("carol")).await;
    for user in [member("dave"), guest("erin")] {
      let caller = person(&app, user).await;
      let refused = start(&app, &caller, &carol, RESET).await;
      assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn only_owners_reset_admins_and_nobody_themselves() {
    let app = app!();
    let alice = person(&app, owner()).await;
    let bob = person(&app, admin()).await;
    let frank = person(&app, TestUser::new("frank", &["admin"])).await;

    for target in [&frank, &alice] {
      let refused = start(&app, &bob, target, RESET).await;
      assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    }
    let own = start(&app, &bob, &bob, RESET).await;
    assert_eq!(own.status, StatusCode::BAD_REQUEST, "{}", own.body);
    let by_owner = start(&app, &alice, &frank, RESET).await;
    assert_eq!(by_owner.status, StatusCode::NO_CONTENT, "{}", by_owner.body);
    // The other steps ask the same.
    for refused in [
      finish(&app, &bob, &frank, RESET).await,
      withdraw(&app, &bob, &frank, RESET).await,
      confirm(&app, &bob, &frank, RESET, &frank.identity).await,
    ] {
      assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    }
    app.stop().await;
  }

  #[tokio::test]
  async fn a_guest_sees_only_resets_of_people_they_share_a_conversation_with() {
    let app = app!();
    let bob = person(&app, admin()).await;
    let carol = person(&app, member("carol")).await;
    let dave = person(&app, member("dave")).await;
    let erin = person(&app, guest("erin")).await;
    let started = start(&app, &bob, &carol, RESET).await;
    assert_eq!(started.status, StatusCode::NO_CONTENT, "{}", started.body);

    assert_eq!(resets(&app, &dave).await.len(), 1);
    assert!(resets(&app, &erin).await.is_empty());
    app.stop().await;
  }
}

mod signatures {
  use super::*;

  #[tokio::test]
  async fn a_notice_must_be_the_callers_and_name_this_person_and_key() {
    let app = app!();
    let bob = person(&app, admin()).await;
    let carol = person(&app, member("carol")).await;
    let dave = person(&app, member("dave")).await;

    let by_somebody_else = post_start(&app, &bob, &carol, &notice(&dave, &carol, RESET)).await;
    let about_somebody_else = post_start(&app, &bob, &carol, &notice(&bob, &dave, RESET)).await;
    for refused in [by_somebody_else, about_somebody_else] {
      assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    }
    let stranger = Person {
      identity: IdentityKeyPair::generate(&mut OsRng),
      ..person(&app, member("carol")).await
    };
    let other_key = start(&app, &bob, &stranger, RESET).await;
    assert_eq!(other_key.error_code(), "encryption_reset_changed");
    // Nothing happened to the person.
    assert_eq!(key_status(&app, &bob, &carol).await, StatusCode::OK);
    assert!(resets(&app, &bob).await.is_empty());
    app.stop().await;
  }
}

mod steps {
  use super::*;

  #[tokio::test]
  async fn a_reset_repeated_after_each_lost_answer_ends_with_a_confirmed_new_key() {
    let app = app!();
    let bob = person(&app, admin()).await;
    let carol = person(&app, member("carol")).await;
    let channel = channel_with(&app, &[&carol.user]).await;

    for _ in 0..2 {
      let started = start(&app, &bob, &carol, RESET).await;
      assert_eq!(started.status, StatusCode::NO_CONTENT, "{}", started.body);
    }
    // While the removals are signed nothing new is set up, and the key stays for them.
    assert_eq!(key_status(&app, &bob, &carol).await, StatusCode::OK);
    let early = enroll_after(&app, &carol, &carol.identity, 60).await;
    assert_eq!(early.1["error_code"], "encryption_reset_running", "{}", early.1);
    // Another reset that didn't get further: gone, nothing to finish.
    let unknown = finish(&app, &bob, &carol, OTHER_RESET).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    for _ in 0..2 {
      let finished = finish(&app, &bob, &carol, RESET).await;
      assert_eq!(finished.status, StatusCode::NO_CONTENT, "{}", finished.body);
    }
    assert_eq!(key_status(&app, &bob, &carol).await, StatusCode::NOT_FOUND);
    let bag = app.get(&carol.user, "/me/key-bag").await;
    assert_eq!(bag.status, StatusCode::NOT_FOUND, "{}", bag.body);
    // The account and its memberships stay.
    let own = app
      .get(&carol.user, &format!("/conversations/{channel}/members"))
      .await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.body);

    // A lost device whose session still runs can't take the new key; a new sign-in can.
    let new_identity = IdentityKeyPair::generate(&mut OsRng);
    let old_sign_in = enroll_after(&app, &carol, &new_identity, -60).await;
    assert_eq!(old_sign_in.1["error_code"], "encryption_reset_sign_in");
    let enrolled = enroll_after(&app, &carol, &new_identity, 60).await;
    assert_eq!(enrolled.0, StatusCode::OK, "{}", enrolled.1);

    let wrong_key = confirm(&app, &bob, &carol, RESET, &carol.identity).await;
    assert_eq!(wrong_key.error_code(), "encryption_reset_changed");
    for _ in 0..2 {
      let confirmed = confirm(&app, &bob, &carol, RESET, &new_identity).await;
      assert_eq!(confirmed.status, StatusCode::NO_CONTENT, "{}", confirmed.body);
    }
    let listed = resets(&app, &bob).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["status"], "enrolled");
    assert_eq!(listed[0]["confirmations"].as_array().unwrap().len(), 1);
    assert_eq!(
      listed[0]["new_key"]["public_key"],
      b64(new_identity.public_key().as_bytes())
    );
    // Clients read on from the newest change they know.
    let revision = listed[0]["revision"].as_u64().unwrap();
    let after = app
      .get(&bob.user, &format!("/identity-resets?after={revision}"))
      .await;
    assert!(after.body["resets"].as_array().unwrap().is_empty());
    app.stop().await;
  }

  #[tokio::test]
  async fn a_second_admin_takes_an_unfinished_reset_over() {
    let app = app!();
    let alice = person(&app, owner()).await;
    let bob = person(&app, admin()).await;
    let carol = person(&app, member("carol")).await;
    start(&app, &bob, &carol, RESET).await;
    let finished = finish(&app, &alice, &carol, RESET).await;
    assert_eq!(finished.status, StatusCode::NO_CONTENT, "{}", finished.body);
    // The keys are gone: it can't be called off, nor started anew.
    let withdrawn = withdraw(&app, &bob, &carol, RESET).await;
    assert_eq!(withdrawn.error_code(), "encryption_reset_changed");
    let again = start(&app, &bob, &carol, OTHER_RESET).await;
    assert_eq!(again.error_code(), "encryption_reset_changed");
    app.stop().await;
  }

  #[tokio::test]
  async fn a_withdrawn_reset_keeps_the_key_and_locks_the_devices_out() {
    let app = app!();
    let bob = person(&app, admin()).await;
    let carol = person(&app, member("carol")).await;
    start(&app, &bob, &carol, RESET).await;
    for _ in 0..2 {
      let withdrawn = withdraw(&app, &bob, &carol, RESET).await;
      assert_eq!(withdrawn.status, StatusCode::NO_CONTENT, "{}", withdrawn.body);
    }
    assert_eq!(key_status(&app, &bob, &carol).await, StatusCode::OK);
    let finished = finish(&app, &bob, &carol, RESET).await;
    assert_eq!(finished.error_code(), "encryption_reset_changed");
    let devices = app.get(&bob.user, &format!("/users/{}/devices", carol.id)).await;
    assert!(
      !devices.body.to_string().contains(&carol.device_id),
      "{}",
      devices.body
    );
    app.stop().await;
  }
}

#[tokio::test]
async fn an_identity_key_is_never_replaced_without_a_reset() {
  let app = app!();
  let carol = person(&app, member("carol")).await;
  let refused = enroll_after(&app, &carol, &IdentityKeyPair::generate(&mut OsRng), 60).await;
  assert_eq!(refused.0, StatusCode::CONFLICT, "{}", refused.1);
  app.stop().await;
}

/// Somebody whose client enrolled, with the keys to sign.
struct Person {
  user: TestUser,
  id: String,
  device_id: String,
  identity: IdentityKeyPair,
  device: DeviceKeyPair,
  certificate: SignedDeviceCertificate,
}

async fn person(app: &TestApp, user: TestUser) -> Person {
  let id = user_id(app, &user).await;
  let device_id = register_device(app, &user).await;
  let crypto_user = CryptoUserId::new(id.parse().unwrap());
  let identity = IdentityKeyPair::generate(&mut OsRng);
  let device = DeviceKeyPair::generate(
    crypto_user,
    CryptoDeviceId::new(device_id.parse().unwrap()),
    &mut OsRng,
  );
  let certificate = identity
    .certify_device(crypto_user, &device.public_keys())
    .unwrap();
  // Refused for somebody who has a key: the caller wants another one that isn't theirs.
  app.put(&user, "/me/identity-key", identity_body(&identity)).await;
  Person {
    user,
    id,
    device_id,
    identity,
    device,
    certificate,
  }
}

/// Whether `viewer` finds an identity key of `target`.
async fn key_status(app: &TestApp, viewer: &Person, target: &Person) -> StatusCode {
  let path = format!("/users/{}/identity-key", target.id);
  app.get(&viewer.user, &path).await.status
}

/// Some providers put no `auth_time` into access tokens. Those people must be able to set up again,
/// so the token's own time counts (e2ee.md §6.7.3, "What it takes from the provider").
#[tokio::test]
async fn a_token_without_auth_time_is_judged_by_its_own_time() {
  let app = app!();
  let bob = person(&app, admin()).await;
  let carol = person(&app, member("carol")).await;
  assert_eq!(
    start(&app, &bob, &carol, RESET).await.status,
    StatusCode::NO_CONTENT
  );
  assert_eq!(
    finish(&app, &bob, &carol, RESET).await.status,
    StatusCode::NO_CONTENT
  );
  let body = identity_body(&IdentityKeyPair::generate(&mut OsRng));
  let now = i64::try_from(now_secs()).unwrap();
  let put = |issued_at: i64| {
    let token = app.token_with(&carol.user, issued_at, &json!({}));
    let (app, body) = (&app, body.clone());
    async move { call_with_token(app, &token, Method::PUT, "/me/identity-key", Some(body)).await }
  };
  let before = put(now - 60).await;
  assert_eq!(before.1["error_code"], "encryption_reset_sign_in", "{}", before.1);
  let after = put(now + 5).await;
  assert_eq!(after.0, StatusCode::OK, "{}", after.1);
}

fn identity_body(identity: &IdentityKeyPair) -> Value {
  json!({
    "public_key": b64(identity.public_key().as_bytes()),
    "signature": "c2ln",
    "key_bag": {"encrypted_key_bag": "YmFn", "wrapped_backup_keys": "d3JhcA=="},
  })
}

/// Enrolls with a sign-in `offset_secs` from now.
async fn enroll_after(
  app: &TestApp,
  person: &Person,
  identity: &IdentityKeyPair,
  offset_secs: i64,
) -> (StatusCode, Value) {
  let now = i64::try_from(now_secs()).unwrap();
  let token = app.token_with(&person.user, now, &json!({"auth_time": now + offset_secs}));
  let body = identity_body(identity);
  call_with_token(app, &token, Method::PUT, "/me/identity-key", Some(body)).await
}

fn notice(signer: &Person, target: &Person, reset: &str) -> Value {
  let document = json!({
    "reset_id": reset,
    "user_id": target.id,
    "old_identity_key": b64(target.identity.public_key().as_bytes()),
    "roster_version": 1,
    "signed_at_ms": 1_000,
  });
  sign(signer, WorkspaceLog::IdentityReset, &document)
}

fn sign(signer: &Person, log: WorkspaceLog, document: &Value) -> Value {
  let payload = serde_json::to_vec(document).unwrap();
  let signature = sign_log_entry(
    &signer.device,
    &signer.certificate,
    log,
    IDENTITY_RESET_FORMAT,
    &payload,
  )
  .unwrap();
  json!({"payload": b64(&payload), "signature": b64(&signature)})
}

async fn start(app: &TestApp, by: &Person, target: &Person, reset: &str) -> Reply {
  post_start(app, by, target, &notice(by, target, reset)).await
}

async fn post_start(app: &TestApp, by: &Person, target: &Person, notice: &Value) -> Reply {
  let path = format!("/admin/users/{}/encryption-reset", target.id);
  app.post(&by.user, &path, json!({"notice": notice})).await
}

async fn finish(app: &TestApp, by: &Person, target: &Person, reset: &str) -> Reply {
  let path = format!("/admin/users/{}/encryption-reset/{reset}/finish", target.id);
  app.post(&by.user, &path, json!({})).await
}

async fn withdraw(app: &TestApp, by: &Person, target: &Person, reset: &str) -> Reply {
  let path = format!("/admin/users/{}/encryption-reset/{reset}", target.id);
  app.delete(&by.user, &path).await
}

async fn confirm(
  app: &TestApp,
  by: &Person,
  target: &Person,
  reset: &str,
  new_identity: &IdentityKeyPair,
) -> Reply {
  let document = json!({
    "reset_id": reset,
    "user_id": target.id,
    "old_identity_key": b64(target.identity.public_key().as_bytes()),
    "new_identity_key": b64(new_identity.public_key().as_bytes()),
  });
  let confirmation = sign(by, WorkspaceLog::IdentityConfirmation, &document);
  let path = format!("/admin/users/{}/encryption-reset/{reset}/confirmation", target.id);
  app
    .put(&by.user, &path, json!({"confirmation": confirmation}))
    .await
}

async fn resets(app: &TestApp, by: &Person) -> Vec<Value> {
  let reply = app.get(&by.user, "/identity-resets").await;
  assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
  reply.body["resets"].as_array().unwrap().clone()
}

fn b64(bytes: &[u8]) -> String {
  STANDARD.encode(bytes)
}
