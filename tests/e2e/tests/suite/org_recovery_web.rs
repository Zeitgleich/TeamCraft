//! Organization recovery from the setup to the renewal (e2ee.md §6.3.1, issue #2802): the real web
//! client in three headless Chromiums, the real Keycloak, the real server. The owner sets it up in the
//! console, a member who lost every device asks for it on a new one, the owner and an admin approve at
//! different times with the code the member reads out, and the member reads an old message. The
//! screenshots go to `target/e2e-artifacts/org-recovery-*.png`.

use std::time::{Duration, Instant};

use chromiumoxide::page::Page;
use reqwest::StatusCode;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, web_dir};
use teamcraft_e2e::{Peer, Stack};

use crate::role_signing_web::{
  CLIENT, Keycloak, PORT, WEB_ORIGIN, finish_first_run, first_sign_in_with, keycloak_sign_in, open_security,
  save_the_kit,
};
use crate::web::{
  TEST_CSP, body_text, click_text, shot, type_until_kept, wait_for_element, wait_for_text, wait_for_text_gone,
};

const OLD_MESSAGE: &str = "written before every device was lost";
const CODE_FIELD: &str = ".recovery-code";
/// The apps look at the workspace once a minute, and each step here waits for one such look.
const ROUND_WAIT: Duration = Duration::from_secs(240);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_admins_give_a_member_who_lost_every_device_their_messages_back() {
  let Some(web_dir) = web_dir() else {
    assert!(
      std::env::var("E2E_REQUIRED").map_or(true, |value| value != "1"),
      "no web build: run tests/e2e/web/build.sh"
    );
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  let _turn = lease_web_port(PORT).await;
  let Some(stack) = Stack::builder()
    .with_port(PORT)
    .with_web_dir(web_dir)
    .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
    .with_env(
      "TEAMCRAFT_SECURITY__PUBLIC_ORIGINS",
      &format!(r#"["{WEB_ORIGIN}"]"#),
    )
    .start()
    .await
  else {
    return;
  };
  Keycloak::connect(CLIENT).await.ensure_role_mapper().await;
  let owner_browser = BrowserSession::launch().await.expect("a browser for the owner");
  let admin_browser = BrowserSession::launch().await.expect("a browser for the admin");
  let member_browser = BrowserSession::launch().await.expect("a browser for the member");
  let owner = owner_browser.new_page(WEB_ORIGIN).await;
  let admin = admin_browser.new_page(WEB_ORIGIN).await;
  let member = member_browser.new_page(WEB_ORIGIN).await;

  // The owner's app signs the admin's role by itself; the setup needs both on the roster.
  first_sign_in_with(&owner, "alice", "alice-dev-pass").await;
  first_sign_in_with(&admin, "bob", "bob-dev-pass").await;
  let mut carol = Peer::enroll(&stack, "carol").await;
  let owner_tokens = stack.tokens("alice");
  let space = stack
    .create_space(&owner_tokens, "Recovery Space", "invite_only")
    .await;
  stack
    .add_space_member(&owner_tokens, &space, &carol.user_id().to_string(), "member")
    .await;
  let channel = carol
    .client
    .create_channel(space.parse().expect("a space ID"), "recovery-channel")
    .await
    .expect("creating the channel");
  carol
    .client
    .send_text(channel, None, OLD_MESSAGE)
    .await
    .expect("sending the message");

  open_security(&owner).await;
  wait_for_text(&owner, "Not set up. Until then, no account can be recovered.").await;
  wait_until(&owner, "the admin is on the roster", |text| {
    !text.contains("Needs at least 2 admins")
  })
  .await;
  panel_shot(&owner, "org-recovery-1-not-set-up").await;
  click_text(&owner, "Set up recovery").await;
  wait_for_text(&owner, "Admins with a key share:").await;
  // By name, though they share no conversation.
  wait_for_text(&owner, "Alice Owner, Bob Admin").await;
  panel_shot(&owner, "org-recovery-2-set-up").await;

  // Everybody's app wraps their backup key to the key the signed roster names; then
  // the member's only device is gone.
  let deadline = Instant::now() + ROUND_WAIT;
  loop {
    carol.pump_reconnecting().await;
    carol
      .client
      .sync_workspace()
      .await
      .expect("syncing the workspace");
    carol
      .client
      .reconcile_org_recovery()
      .await
      .expect("wrapping for the organization");
    carol
      .client
      .sync_account_data()
      .await
      .expect("uploading the key bag");
    let status = stack
      .get(&owner_tokens, "/org-recovery/status")
      .await
      .expect(StatusCode::OK);
    let wrapped = status.body["keys"][0]["protected_count"].as_u64().unwrap_or(0);
    if wrapped == 3 {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "{wrapped} of 3 people wrapped their key"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
  }
  drop(carol);

  keycloak_sign_in(&member, "carol", "carol-dev-pass").await;
  click_text(&member, "Ask my IT department").await;
  // Disabled until the app knows whether it still holds an earlier request.
  wait_for_element(&member, ".step-actions .btn-primary:not(:disabled)").await;
  click_text(&member, "Show the code for my IT department").await;
  let code = code_on(&member).await;
  shot(&member, "org-recovery-3-code").await;

  // The admin first, with a slip; then their app restarts, which must not lose the approval.
  open_security(&admin).await;
  wait_for_text(&admin, "Open requests").await;
  type_until_kept(&admin, CODE_FIELD, "0000 0000 0000 0000").await;
  approve(&admin).await;
  wait_for_text(&admin, "The code doesn't match.").await;
  panel_shot(&admin, "org-recovery-4-wrong-code").await;
  admin
    .evaluate(
      "(() => { const el = document.querySelector('.recovery-code'); el.value = ''; el.dispatchEvent(new Event('input', {bubbles: true})); })()",
    )
    .await
    .unwrap();
  type_until_kept(&admin, CODE_FIELD, &code).await;
  approve(&admin).await;
  wait_for_text(&admin, "You approved. Waiting for other admins.").await;
  panel_shot(&admin, "org-recovery-5-first-approval").await;
  admin.reload().await.unwrap();

  wait_for_text(&owner, "Open requests").await;
  type_until_kept(&owner, CODE_FIELD, &code).await;
  approve(&owner).await;

  click_text(&member, "Continue").await;
  wait_for_text(&member, "I wrote the key down on paper").await;
  save_the_kit(&member).await;
  wait_until(&member, "the admins' answer arrives", |text| {
    text.contains("Approved. You can finish now.")
  })
  .await;
  shot(&member, "org-recovery-6-ready").await;
  click_text(&member, "Finish recovery").await;
  wait_for_element(&member, "nav, aside, [data-sidebar]").await;
  finish_first_run(&member).await;
  open_channel(&member).await;
  wait_for_text(&member, OLD_MESSAGE).await;
  shot(&member, "org-recovery-7-old-message").await;

  // The owner is told until the key is renewed.
  wait_until(&owner, "the owner is asked to renew", |text| {
    text.contains("The recovery key was used.") && !text.contains("Open requests")
  })
  .await;
  panel_shot(&owner, "org-recovery-8-renewal-due").await;
  click_text(&owner, "Renew recovery key").await;
  wait_for_text_gone(&owner, "The recovery key was used.").await;
  panel_shot(&owner, "org-recovery-9-renewed").await;

  let log = stack.server_log();
  assert!(!log.contains(&code), "the code isn't in the server's log");
  owner_browser.close().await;
  admin_browser.close().await;
  member_browser.close().await;
  stack.stop().await;
}

/// The code the member's device shows, as it would be read out.
async fn code_on(page: &Page) -> String {
  wait_for_element(page, ".org-recovery-code")
    .await
    .inner_text()
    .await
    .unwrap()
    .expect("a code")
    .trim()
    .to_owned()
}

/// A screenshot with the recovery section in view.
async fn panel_shot(page: &Page, name: &str) {
  let script = "(() => { const el = [...document.querySelectorAll('legend')].find(e => e.innerText === 'Account recovery'); if (el) el.scrollIntoView({block: 'start', behavior: 'instant'}); })()";
  page.evaluate(script).await.unwrap();
  tokio::time::sleep(Duration::from_millis(500)).await;
  shot(page, name).await;
}

/// "Approve" of the one open request (the page has other buttons with that word).
async fn approve(page: &Page) {
  let clicked = page
    .evaluate(
      "(() => { const el = document.querySelector('.recovery-request .btn-primary'); if (!el || el.disabled) return false; el.click(); return true; })()",
    )
    .await
    .unwrap()
    .into_value::<bool>()
    .unwrap();
  assert!(clicked, "no request to approve:\n{}", body_text(page).await);
}

async fn open_channel(page: &Page) {
  wait_for_element(page, ".space-btn[aria-label^=\"Recovery Space\"]").await;
  page
    .evaluate("document.querySelector('.space-btn[aria-label^=\"Recovery Space\"]').click()")
    .await
    .unwrap();
  click_text(page, "recovery-channel").await;
}

/// Waits for something the apps do at their next look at the workspace.
async fn wait_until(page: &Page, what: &str, is_done: impl Fn(&str) -> bool) {
  let deadline = Instant::now() + ROUND_WAIT;
  loop {
    let text = body_text(page).await;
    if is_done(&text) {
      return;
    }
    assert!(Instant::now() < deadline, "{what}: the page says\n{text}");
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
}
