//! The menu in the head of a space's sidebar: browsing channels, inviting people and the space's
//! settings are only in there, so it has to offer each person what they may do, and a guest nothing
//! more. The real web client and server, with a member and a guest of the same space.

use chromiumoxide::page::Page;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::{channel_with, space_with};
use teamcraft_e2e::{Peer, Stack};

use crate::perf::sign_in_and_unlock;
use crate::web::{click_text, shot, wait_for_element, wait_for_text};

/// The port `sign_in_and_unlock` signs in on; the lease keeps the browser tests that share it apart.
const PORT: u16 = 8090;
const WEB_ORIGIN: &str = "http://127.0.0.1:8090";
const SPACE: &str = "Project A";
const MENU_BUTTON: &str = ".sidebar-head [aria-label=\"Space menu\"]";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_space_menu_offers_a_guest_neither_browsing_nor_inviting() {
  let Some(web_dir) = web_dir() else {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  let _turn = lease_web_port(PORT).await;
  let Some(stack) = Stack::builder()
    .with_port(PORT)
    .with_web_dir(web_dir)
    .start()
    .await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let mut dave = Peer::enroll(&stack, "dave").await;
  let space = space_with(&stack, &alice, SPACE, &[(&dave, "guest")]).await;
  channel_with(&mut alice, space, "shared", &mut [&mut dave]).await;

  let admin_items = space_menu_of("alice").await;
  for offered in ["Browse channels", "Invite people", "Settings"] {
    assert!(
      has(&admin_items, offered),
      "{offered} for an admin: {admin_items:?}"
    );
  }

  let guest_items = space_menu_of("dave").await;
  for refused in ["Browse channels", "Invite people", "New channel", "Delete space"] {
    assert!(
      !has(&guest_items, refused),
      "{refused} for a guest: {guest_items:?}"
    );
  }
  assert!(
    has(&guest_items, "Notifications") && has(&guest_items, "Settings"),
    "{guest_items:?}"
  );
  stack.stop().await;
}

/// Signs `username` in, opens the space's menu with the keyboard and returns its entries. For who may
/// browse, it follows that entry to its dialog.
async fn space_menu_of(username: &str) -> Vec<String> {
  let browser = BrowserSession::launch().await.expect("a browser");
  let page = browser.new_page("about:blank").await;
  prefer_mouse(&page).await;
  sign_in_and_unlock(&page, WEB_ORIGIN, username).await;
  let space = format!(".space-btn[aria-label^=\"{SPACE}\"]");
  wait_for_element(&page, &space).await.click().await.unwrap();
  let button = wait_for_element(&page, MENU_BUTTON).await;
  button.focus().await.unwrap().press_key("Enter").await.unwrap();
  wait_for_element(&page, "[role=menu] [role=menuitem]").await;
  shot(&page, &format!("space-menu-{username}")).await;
  let items = menu_items(&page).await;
  if has(&items, "Browse channels") {
    click_text(&page, "Browse channels").await;
    wait_for_element(&page, "[role=dialog]").await;
    wait_for_text(&page, "shared").await;
  }
  browser.close().await;
  items
}

async fn menu_items(page: &Page) -> Vec<String> {
  page
    .evaluate("[...document.querySelectorAll('[role=menu] [role=menuitem]')].map(e => e.innerText.trim())")
    .await
    .unwrap()
    .into_value()
    .unwrap()
}

fn has(items: &[String], label: &str) -> bool {
  items.iter().any(|item| item.starts_with(label))
}
