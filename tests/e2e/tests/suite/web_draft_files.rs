//! A draft's file on two devices of one account (issue #2821): a file picked in the web composer and
//! removed on the other device leaves the open composer; the text typed there stays, and sending
//! posts it without the file.

use std::time::Duration;

use chromiumoxide::page::Page;
use teamcraft_core::store::{LocalStore, MessageContent, MessageFilter, StoredMessage};
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::{ConversationId, UserId};

use crate::cached_start::wait_until_gone;
use crate::pending_echo::type_into_composer;
use crate::perf::sign_in_and_unlock;
use crate::web::{TEST_CSP, wait_for_element, wait_for_text};

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
const WAIT: Duration = Duration::from_secs(60);
const CAPTION: &str = "only the words are left";

/// Two small text files into the composer's file input, as a picker does.
const PICK_TWO_FILES: &str = r"(() => {
  const transfer = new DataTransfer();
  transfer.items.add(new File(['one'], 'first.txt', { type: 'text/plain' }));
  transfer.items.add(new File(['two'], 'second.txt', { type: 'text/plain' }));
  const input = document.querySelector('input[type=file][multiple]');
  input.files = transfer.files;
  input.dispatchEvent(new Event('change', { bubbles: true }));
})()";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_draft_file_removed_on_the_other_device_leaves_the_open_composer() {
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
    // The files go up from the page, to the dev stack's storage.
    .with_env(
      "TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY",
      &TEST_CSP.replace("connect-src 'self'", "connect-src 'self' http://127.0.0.1:3900"),
    )
    .start()
    .await
  else {
    return;
  };
  let Some(browser) = BrowserSession::launch().await else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  // Carol's other device; the browser is the one with the open composer.
  let mut phone = Peer::enroll(&stack, "carol").await;
  let carol: UserId = phone.user_id();
  let space = space_with(&stack, &alice, "Space", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;

  let (alice_ref, phone_ref) = (&mut alice, &mut phone);
  browser
    .screenshot_on_failure("draft-files", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock(&page, WEB_ORIGIN, "carol").await;
      let channel = alice_ref.client.create_channel(space, "drafts").await.unwrap();
      alice_ref.client.add_member(channel, carol).await.unwrap();
      page.goto(format!("{WEB_ORIGIN}/c/{channel}")).await.unwrap();
      wait_for_element(&page, "[data-composer]").await;

      page.evaluate(PICK_TWO_FILES).await.unwrap();
      wait_for_text(&page, "second.txt").await;
      type_into_composer(&page, CAPTION).await;

      remove_on_the_phone(phone_ref, channel, "first.txt").await;
      wait_until_chips(&page, &["second.txt"]).await;
      remove_on_the_phone(phone_ref, channel, "second.txt").await;
      wait_until_gone(&page, ".attachment-chips .chip").await;

      let composer = type_into_composer(&page, "").await;
      composer.press_key("Enter").await.unwrap();
      alice_ref.wait_for_text(channel, CAPTION).await;
      assert_eq!(sent_files(alice_ref, channel), 0, "a removed file was sent");
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

/// Waits until the file reached the other device, and takes it out of the draft there.
async fn remove_on_the_phone(phone: &mut Peer, channel: ConversationId, name: &str) {
  let deadline = tokio::time::Instant::now() + WAIT;
  loop {
    phone.pump().await;
    phone.client.sync_account_data().await.unwrap();
    let data = phone.client.account_data();
    let maybe_id = data
      .draft_files(channel, None)
      .into_iter()
      .find(|(_, file)| file.attachment.file_name == name)
      .map(|(id, _)| id.to_owned());
    if let Some(id) = maybe_id {
      phone
        .client
        .update_account_data(|data, now| data.take_draft_file(&id, now).is_some())
        .unwrap();
      phone.client.sync_account_data().await.unwrap();
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "{name} never reached the other device"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

async fn wait_until_chips(page: &Page, names: &[&str]) {
  let script = "[...document.querySelectorAll('.attachment-chips .chip-name')].map(e => e.textContent)";
  let deadline = tokio::time::Instant::now() + WAIT;
  loop {
    let shown: Vec<String> = page
      .evaluate(script)
      .await
      .ok()
      .and_then(|value| value.into_value().ok())
      .unwrap_or_default();
    if shown == names {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the composer shows {shown:?}, not {names:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// How many files the message with the caption carries, as Alice received it.
fn sent_files(alice: &Peer, channel: ConversationId) -> usize {
  alice
    .store
    .messages(channel, MessageFilter::All)
    .unwrap()
    .into_iter()
    .find_map(|stored: StoredMessage| match stored.content {
      MessageContent::Text { body, meta, .. } if body == CAPTION => Some(meta.attachments.len()),
      _ => None,
    })
    .expect("the message arrived")
}
