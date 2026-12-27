//! A file the server refuses, in the web client (issue #2820): without text or another file, its
//! message stays with the sender as not sent, says why, survives a reload and can be deleted.

use teamcraft_core::store::{LocalStore, MessageContent, MessageFilter};
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::{ConversationId, UserId};

use crate::pending_echo::type_into_composer;
use crate::perf::sign_in_and_unlock;
use crate::web::{TEST_CSP, click_text, shot, wait_for_element, wait_for_text, wait_for_text_gone};

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
const MAX_ATTACHMENT_BYTES: &str = "100000";
const FILE_NAME: &str = "recording.bin";
const REASON: &str = "File is too large. The limit is";
const CAPTION: &str = "the recording is attached";
const LATER: &str = "sent afterwards";

/// A file over the limit into the composer's file input, as a picker does.
const PICK_LARGE_FILE: &str = r"(() => {
  const transfer = new DataTransfer();
  transfer.items.add(new File([new Uint8Array(300000)], 'recording.bin', { type: 'application/octet-stream' }));
  const input = document.querySelector('input[type=file][multiple]');
  input.files = transfer.files;
  input.dispatchEvent(new Event('change', { bubbles: true }));
})()";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_of_only_a_refused_file_stays_with_its_sender() {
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
    .with_env("TEAMCRAFT_STORAGE__MAX_ATTACHMENT_BYTES", MAX_ATTACHMENT_BYTES)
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
  drop(Peer::enroll(&stack, "carol").await);
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(&stack, &alice, "Space", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;

  let alice_ref = &mut alice;
  browser
    .screenshot_on_failure("failed-upload", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock(&page, WEB_ORIGIN, "carol").await;
      let channel = alice_ref.client.create_channel(space, "files").await.unwrap();
      alice_ref.client.add_member(channel, carol).await.unwrap();
      let address = format!("{WEB_ORIGIN}/c/{channel}");
      page.goto(address.as_str()).await.unwrap();
      let composer = wait_for_element(&page, "[data-composer]").await;

      page.evaluate(PICK_LARGE_FILE).await.unwrap();
      wait_for_text(&page, FILE_NAME).await;
      composer.focus().await.unwrap();
      composer.press_key("Enter").await.unwrap();
      wait_for_element(&page, ".msg-failed").await;
      wait_for_text(&page, REASON).await;
      shot(&page, "failed-upload-only-file").await;

      page.goto(address.as_str()).await.unwrap();
      wait_for_element(&page, ".msg-failed").await;
      wait_for_text(&page, REASON).await;

      click_text(&page, "Delete").await;
      wait_for_text_gone(&page, FILE_NAME).await;

      // With text the message goes out; the sender still sees what became of the file.
      page.evaluate(PICK_LARGE_FILE).await.unwrap();
      wait_for_text(&page, FILE_NAME).await;
      let composer = type_into_composer(&page, CAPTION).await;
      composer.press_key("Enter").await.unwrap();
      alice_ref.wait_for_text(channel, CAPTION).await;
      wait_for_text(&page, REASON).await;
      shot(&page, "failed-upload-with-text").await;

      let composer = type_into_composer(&page, LATER).await;
      composer.press_key("Enter").await.unwrap();
      alice_ref.wait_for_text(channel, LATER).await;
      assert_eq!(
        received_bodies(alice_ref, channel),
        [CAPTION, LATER],
        "nothing empty arrived"
      );
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

/// The texts of every message that arrived, an empty one included.
fn received_bodies(peer: &Peer, channel: ConversationId) -> Vec<String> {
  peer
    .store
    .messages(channel, MessageFilter::All)
    .unwrap()
    .into_iter()
    .filter_map(|stored| match stored.content {
      MessageContent::Text { body, .. } => Some(body),
      _ => None,
    })
    .collect()
}
