//! Sharing a personal calendar with somebody (docs/calendar.md §5.4) in the web client: two people
//! in two browsers. The owner gives access to read, then to edit, and takes it away while the server
//! is unreachable, which goes through once it is back. Then she offers the calendar to everyone in the
//! team, he adds it himself, and the end of the offer takes it from him.

use std::time::Duration;

use chromiumoxide::page::Page;
use teamcraft_core::workspace::RosterRole;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::{Peer, Stack};
use tokio::time::{Instant, sleep};

use crate::perf::sign_in_and_unlock;
use crate::web::{
  body_text, click_selector, click_text, set_value, shot, wait_for_element, wait_for_text, wait_for_text_gone,
};

/// The port `sign_in_and_unlock` signs in on; the lease keeps the browser tests that share it apart.
const PORT: u16 = 8090;
const WEB_ORIGIN: &str = "http://127.0.0.1:8090";
const WAIT: Duration = Duration::from_secs(30);
const TEAM_LEVEL: &str = "#cal-share-team";
const OFFER: &str = ".modal .settings-member";
const LEVEL_OF_PERSON: &str = ".settings-member select";
const SHARED_CALENDAR: &str = "[aria-labelledby=cal-list-shared] .cal-list-row";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_calendar_is_shared_changed_and_withdrawn_while_offline() {
  let Some(web_dir) = web_dir() else {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  let _turn = lease_web_port(PORT).await;
  let Some(mut stack) = Stack::builder()
    .with_port(PORT)
    .with_web_dir(web_dir)
    .start()
    .await
  else {
    return;
  };
  let (Some(owners), Some(readers)) = (
    BrowserSession::launch_with_pointer(&[]).await,
    BrowserSession::launch_with_pointer(&[]).await,
  ) else {
    return;
  };
  let alice = {
    let mut alice = Peer::enroll(&stack, "alice").await;
    let bob = Peer::enroll(&stack, "bob").await;
    let roles = [
      (alice.user_id(), RosterRole::Owner),
      (bob.user_id(), RosterRole::Admin),
    ];
    alice.client.publish_roster(&roles).await.unwrap();
    alice
  };
  stack.create_space(&alice.tokens, "Project A", "open").await;

  let (alice, bob) = (owners.page.clone(), readers.page.clone());
  for (page, user) in [(&alice, "alice"), (&bob, "bob")] {
    prefer_mouse(page).await;
    sign_in_and_unlock(page, WEB_ORIGIN, user).await;
    page.goto(format!("{WEB_ORIGIN}/calendar")).await.unwrap();
    wait_for_element(page, ".cal-list-more").await;
    // The agenda starts today, whatever day of the week the test runs on.
    click_selector(page, ".cal-view-btn").await;
    click_text(page, "Agenda").await;
  }
  let stack_ref = &mut stack;
  let bob_ref = &bob;
  owners
    .screenshot_on_failure("calendar-share-owner", |alice| async move {
      readers
        .screenshot_on_failure("calendar-share-reader", |_| async move {
          run(stack_ref, &alice, bob_ref).await;
        })
        .await;
      readers.close().await;
    })
    .await;
  owners.close().await;
  stack.stop().await;
}

async fn run(stack: &mut Stack, alice: &Page, bob: &Page) {
  add_entry(alice, "Dentist", None).await;
  open_share_dialog(alice).await;
  // The dialog has faded in.
  sleep(Duration::from_millis(500)).await;
  shot(alice, "calendar-share-empty").await;

  // Read: Bob sees the calendar and the entry from before, and can't change it.
  share_with(alice, "bob").await;
  wait_for_element(alice, LEVEL_OF_PERSON).await;
  wait_for_text(alice, "Bob Admin").await;
  assert!(!body_text(alice).await.contains("Someone"));
  wait_for_text_gone(alice, "Sharing existing entries").await;
  shot(alice, "calendar-share-read").await;
  wait_for_element(bob, SHARED_CALENDAR).await;
  wait_for_text(bob, "Dentist").await;
  shot(bob, "calendar-shared-with-me").await;
  click_text_in(bob, ".cal-agenda-open", "Dentist").await;
  wait_for_text(bob, "You can see this entry but not change it.").await;
  wait_for_script(
    bob,
    "document.querySelector('#cal-calendar').selectedOptions[0].text.includes('Alice')",
  )
  .await;
  shot(bob, "calendar-shared-read-only").await;
  click_text(bob, "Cancel").await;

  // Edit: Bob writes an entry into Alice's calendar.
  set_value(alice, LEVEL_OF_PERSON, "edit").await;
  add_entry(bob, "Bring the report", Some("Alice")).await;
  click_selector(alice, ".modal-foot button").await;
  wait_for_text(alice, "Bring the report").await;
  shot(alice, "calendar-shared-edited").await;

  // Offline: giving access fails with a message, taking it away waits and goes through.
  open_share_dialog(alice).await;
  wait_for_element(alice, LEVEL_OF_PERSON).await;
  stack.stop_server().await;
  set_value(alice, LEVEL_OF_PERSON, "read").await;
  wait_for_element(alice, ".settings-member [role=alert]").await;
  shot(alice, "calendar-share-offline-level").await;
  let level: String = alice
    .evaluate(format!("document.querySelector({LEVEL_OF_PERSON:?}).value"))
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert_eq!(level, "edit", "the level that stands shows again");
  click_selector(alice, ".settings-member .icon-btn").await;
  wait_for_text(alice, "Access is removed once the server can be reached.").await;
  shot(alice, "calendar-share-offline-withdrawn").await;
  stack.spawn_server().unwrap();
  stack.wait_for_server(WAIT).await.unwrap();
  wait_until_gone(alice, LEVEL_OF_PERSON).await;
  wait_until_gone(bob, SHARED_CALENDAR).await;
  shot(bob, "calendar-share-withdrawn").await;
  offer_to_team(alice, bob).await;
}

/// Alice's share dialog is open, and nobody has access.
async fn offer_to_team(alice: &Page, bob: &Page) {
  set_value(alice, TEAM_LEVEL, "read").await;
  wait_for_script(
    alice,
    &format!("(() => {{ const s = document.querySelector({TEAM_LEVEL:?}); return !s.disabled && s.value === 'read'; }})()"),
  )
  .await;
  assert!(is_true(bob, &format!("!document.querySelector({SHARED_CALENDAR:?})")).await);

  click_selector(bob, "[aria-labelledby=cal-list-shared] .sb-section-action").await;
  wait_for_element(bob, OFFER).await;
  wait_for_text(bob, "Alice").await;
  sleep(Duration::from_millis(500)).await;
  shot(bob, "calendar-offers").await;
  click_text_in(bob, &format!("{OFFER} button"), "Add").await;
  wait_for_element(bob, SHARED_CALENDAR).await;
  wait_for_text(bob, "Added").await;
  shot(bob, "calendar-offers-added").await;
  click_selector(bob, ".modal-foot button").await;
  wait_for_text(bob, "Dentist").await;

  wait_for_text(alice, "Added through").await;
  shot(alice, "calendar-share-team").await;
  set_value(alice, TEAM_LEVEL, "none").await;
  wait_for_text(alice, "1 person who added this calendar loses access.").await;
  shot(alice, "calendar-share-team-end").await;
  click_selector(alice, ".set-confirm .btn-danger").await;
  wait_until_gone(alice, ".settings-member").await;
  wait_until_gone(bob, SHARED_CALENDAR).await;
}

async fn open_share_dialog(page: &Page) {
  click_selector(page, "[aria-labelledby=cal-list-personal] .cal-list-more").await;
  click_text_in(page, ".menu-item", "Share\u{2026}").await;
  wait_for_element(page, "#people-picker-filter").await;
}

async fn share_with(page: &Page, name: &str) {
  set_value(page, "#people-picker-filter", name).await;
  wait_for_element(page, "#people-picker-list .person-item").await;
  click_selector(page, "#people-picker-list .person-item").await;
  wait_for_element(page, ".cal-share-line .btn-primary:not([disabled])").await;
  click_selector(page, ".cal-share-line .btn-primary").await;
}

/// Adds an entry through the editor, to the calendar whose name has `maybe_calendar` in it.
async fn add_entry(page: &Page, title: &str, maybe_calendar: Option<&str>) {
  if let Some(name) = maybe_calendar {
    wait_for_script(
      page,
      "[...document.querySelectorAll('[aria-labelledby=cal-list-shared] .cal-list-more')].length > 0",
    )
    .await;
    // The level arrives with the next change of the list: until then the editor doesn't offer it.
    let script = format!(
      "(() => {{ const select = document.querySelector('#cal-calendar'); return !!select && [...select.options].some(o => o.text.includes({name:?})); }})()"
    );
    let deadline = Instant::now() + WAIT;
    loop {
      click_selector(page, ".cal-new-main").await;
      wait_for_element(page, "#cal-title").await;
      if is_true(page, &script).await {
        break;
      }
      assert!(
        Instant::now() < deadline,
        "no calendar of {name} to write to: {}",
        body_text(page).await
      );
      click_text(page, "Cancel").await;
      sleep(Duration::from_millis(500)).await;
    }
    let pick = format!(
      "(() => {{ const select = document.querySelector('#cal-calendar'); select.value = [...select.options].find(o => o.text.includes({name:?})).value; select.dispatchEvent(new Event('change', {{bubbles: true}})); return true; }})()"
    );
    assert!(is_true(page, &pick).await);
  } else {
    click_selector(page, ".cal-new-main").await;
    wait_for_element(page, "#cal-title").await;
  }
  set_value(page, "#cal-title", title).await;
  click_text_in(page, ".modal button.btn-primary, button.btn-primary", "Save").await;
  wait_until_gone(page, "#cal-title").await;
  wait_for_text(page, title).await;
}

async fn click_text_in(page: &Page, selector: &str, text: &str) {
  let script = format!(
    "(() => {{ const el = [...document.querySelectorAll({selector:?})].find(e => (e.innerText + (e.getAttribute('aria-label') ?? '')).includes({text:?})); if (!el) return false; el.click(); return true; }})()"
  );
  wait_for_script(page, &script).await;
}

async fn wait_until_gone(page: &Page, selector: &str) {
  wait_for_script(page, &format!("!document.querySelector({selector:?})")).await;
}

async fn wait_for_script(page: &Page, script: &str) {
  let deadline = Instant::now() + WAIT * 2;
  while !is_true(page, script).await {
    assert!(
      Instant::now() < deadline,
      "still not true: {script}; the page says:\n{}",
      body_text(page).await
    );
    sleep(Duration::from_millis(200)).await;
  }
}

async fn is_true(page: &Page, script: &str) -> bool {
  page
    .evaluate(script)
    .await
    .ok()
    .and_then(|value| value.into_value::<bool>().ok())
    .unwrap_or(false)
}
