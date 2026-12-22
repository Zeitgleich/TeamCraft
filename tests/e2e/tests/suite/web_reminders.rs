//! Reminders in the web client (docs/reminders.md): "Remind me" on a message, the list, and one
//! reminder set, moved and dismissed on two devices of the same person.

use std::time::Duration;

use chromiumoxide::page::Page;
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::reminders::{Reminder, ReminderCommand, ReminderSubject};
use teamcraft_core::clock::SystemClock;
use teamcraft_core::ui_backend::{CoreChatBackend, CoreCommand};
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::{channel_with, space_with};
use teamcraft_e2e::{Peer, Stack};

use crate::pending_echo::type_into_composer;
use crate::perf::sign_in_and_unlock;
use crate::web::{TEST_CSP, shot, wait_for_element, wait_for_text, wait_for_text_gone, wait_until_set_up};

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
const MESSAGE: &str = "please check the site plan";
const NOTE: &str = "water the plants";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reminder_is_set_in_the_page_and_handled_on_either_device() {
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
    .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
    .start()
    .await
  else {
    return;
  };
  let Some(browser) = BrowserSession::launch().await else {
    return;
  };
  // Carol's other device: the core the phones run.
  let mut phone = Peer::enroll(&stack, "carol").await;
  let mut alice = Peer::enroll(&stack, "alice").await;
  let space = space_with(&stack, &alice, "Space", &[(&phone, "member")]).await;
  let channel = channel_with(&mut alice, space, "work", &mut [&mut phone]).await;
  // `wait_until_set_up` looks for it.
  phone
    .client
    .send_text(channel, None, "hello from carol")
    .await
    .unwrap();

  let (alice_ref, phone_ref) = (&mut alice, &mut phone);
  browser
    .screenshot_on_failure("reminders", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock(&page, WEB_ORIGIN, "carol").await;
      page.goto(format!("{WEB_ORIGIN}/c/{channel}")).await.unwrap();
      wait_for_element(&page, "[data-composer]").await;
      wait_until_set_up(alice_ref, phone_ref, &page).await;
      alice_ref.client.send_text(channel, None, MESSAGE).await.unwrap();
      wait_for_text(&page, MESSAGE).await;
      phone_ref.wait_for_text(channel, MESSAGE).await;

      remind_in_one_hour(&page).await;
      let set = reminder_on(
        phone_ref,
        |reminder| matches!(&reminder.subject, ReminderSubject::Message(message) if message.body == MESSAGE),
      )
      .await;

      note_by_slash_command(&page).await;
      let note = reminder_on(
        phone_ref,
        |reminder| matches!(&reminder.subject, ReminderSubject::Note { text } if text == NOTE),
      )
      .await;
      open_the_list(&page).await;
      wait_for_text(&page, MESSAGE).await;
      wait_for_text(&page, NOTE).await;
      shot(&page, "reminders-list").await;

      // Dismissed on the phone, it leaves the page's list.
      run(phone_ref, ReminderCommand::Dismiss { id: note.id }).await;
      wait_for_text_gone(&page, NOTE).await;

      // Moved on the phone to a few seconds from now, it comes due in the page, which says it
      // showed it: the phone stays quiet.
      let due_at = now_ms() + 8_000;
      let moved = ReminderCommand::Change {
        id: set.id,
        due_at,
        maybe_text: None,
      };
      run(phone_ref, moved).await;
      wait_for_element(&page, ".reminder-due-mark").await;
      shot(&page, "reminders-due").await;
      reminder_on(phone_ref, |reminder| {
        reminder.due_at == due_at && reminder.was_shown
      })
      .await;

      click_button(&page, "Done").await;
      wait_for_text(&page, "No reminders").await;
      sync_until(phone_ref, <[_]>::is_empty).await;
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

/// "Remind me" in the message's menu, and a quick time.
async fn remind_in_one_hour(page: &Page) {
  // The row under the mouse shows its toolbar.
  let rows = page.find_elements("[data-msg-id]").await.unwrap();
  rows.last().unwrap().hover().await.unwrap();
  let more = wait_for_element(page, "button[aria-label='More actions'][aria-haspopup=menu]").await;
  more.click().await.unwrap();
  wait_for_text(page, "Remind me").await;
  shot(page, "reminders-menu").await;
  click_button(page, "Remind me").await;
  wait_for_text(page, "Tomorrow morning").await;
  shot(page, "reminders-dialog").await;
  click_button(page, "In 1 hour").await;
  wait_for_text(page, "Reminder set for").await;
}

/// Clicks the button or link itself: `click_text` takes the list entry around it.
async fn click_button(page: &Page, text: &str) {
  let selector = "button, a";
  let script = format!(
    "(() => {{ const found = [...document.querySelectorAll({selector:?})].find(e => e.innerText.trim().startsWith({text:?})); \
     found?.click(); return !!found; }})()"
  );
  let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
  while !page
    .evaluate(script.as_str())
    .await
    .is_ok_and(|result| result.into_value().unwrap_or(false))
  {
    assert!(tokio::time::Instant::now() < deadline, "no button {text:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

async fn note_by_slash_command(page: &Page) {
  let composer = type_into_composer(page, &format!("/remind in 2h {NOTE}")).await;
  composer.press_key("Enter").await.unwrap();
}

async fn open_the_list(page: &Page) {
  click_button(page, "Saved").await;
  click_button(page, "Reminders").await;
}

/// The reminder `wanted` on the other device, once it arrived there.
async fn reminder_on(peer: &mut Peer, wanted: impl Fn(&Reminder) -> bool) -> Reminder {
  sync_until(peer, |reminders| reminders.iter().any(&wanted)).await;
  reminders(peer).into_iter().find(wanted).unwrap()
}

/// Fetches the account data as the apps do on the gateway's word, until `is_done`.
pub(crate) async fn sync_until(peer: &mut Peer, is_done: impl Fn(&[Reminder]) -> bool) {
  // A page that just signed in was seen to upload its first change only after about a minute, the
  // pause `Upkeep` keeps after an attempt that didn't finish.
  let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
  while !is_done(&reminders(peer)) {
    assert!(
      tokio::time::Instant::now() < deadline,
      "the other device has {:?}",
      reminders(peer)
    );
    peer.client.sync_account_data().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
  }
}

pub(crate) fn reminders(peer: &Peer) -> Vec<Reminder> {
  CoreChatBackend::new(peer.store.clone(), peer.user_id(), Box::new(SystemClock))
    .reminder_overview()
    .reminders
}

pub(crate) async fn run(peer: &mut Peer, command: ReminderCommand) {
  peer
    .client
    .run_ui_command(CoreCommand::Reminder(command))
    .await
    .unwrap();
  peer.client.sync_account_data().await.unwrap();
}

pub(crate) fn now_ms() -> i64 {
  let elapsed = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or(Duration::ZERO);
  i64::try_from(elapsed.as_millis()).unwrap()
}
