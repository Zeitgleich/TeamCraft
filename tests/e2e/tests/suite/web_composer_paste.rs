//! Pasting into the composer under the app's CSP: bold that comes with a paste can be taken away
//! again (a heading's own weight isn't bold), and Ctrl+Shift+V pastes the text as it is.

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::input::{DispatchKeyEventParams, DispatchKeyEventType};
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::page::Page;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::{channel_with, space_with};
use teamcraft_e2e::{Peer, Stack};
use tokio::time::Instant;

use crate::perf::sign_in_and_unlock;
use crate::web::{TEST_CSP, wait_for_element, wait_until_set_up};

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
const EDITOR: &str = "[data-composer]";
const BOLD: &str = "button.format-btn[aria-keyshortcuts='Control+B']";
const WAIT: Duration = Duration::from_secs(30);

// DevTools modifier bits.
const ALT: i64 = 1;
const CTRL: i64 = 2;
const SHIFT: i64 = 8;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pasted_bold_can_be_removed_and_a_plain_paste_keeps_the_text_as_it_is() {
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
  let mut phone = Peer::enroll(&stack, "carol").await;
  let mut alice = Peer::enroll(&stack, "alice").await;
  let space = space_with(&stack, &alice, "Space", &[(&phone, "member")]).await;
  let channel = channel_with(&mut alice, space, "work", &mut [&mut phone]).await;
  phone
    .client
    .send_text(channel, None, "hello from carol")
    .await
    .unwrap();

  let (alice_ref, phone_ref) = (&mut alice, &mut phone);
  browser
    .screenshot_on_failure("composer-paste", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock(&page, WEB_ORIGIN, "carol").await;
      page.goto(format!("{WEB_ORIGIN}/c/{channel}")).await.unwrap();
      wait_for_element(&page, EDITOR).await;
      wait_until_set_up(alice_ref, phone_ref, &page).await;
      wait_for_element(&page, ".composer-format-toggle")
        .await
        .click()
        .await
        .unwrap();
      wait_for_element(&page, BOLD).await;
      wait_for_element(&page, EDITOR).await.click().await.unwrap();

      // A heading with explicit bold: it comes in as a heading without a bold of its own.
      set_clipboard(
        &page,
        "AB*CD*EF",
        Some("<h1><strong><span style=\"font-weight:700\">AB*CD*EF</span></strong></h1>"),
      )
      .await;
      press(&page, "v", "KeyV", CTRL, Some("Paste")).await;
      wait_until(&page, &format!("!!document.querySelector('{EDITOR} h1')")).await;
      assert_eq!(count(&page, "strong, b, [style]").await, 0);
      wait_until(&page, &bold_state("false", "true")).await;
      // Bold has nothing to do in a heading, also from the keyboard.
      press(&page, "b", "KeyB", CTRL, None).await;
      assert_eq!(count(&page, "strong, b, [style]").await, 0);
      // As a paragraph, nothing of the weight stays.
      press(&page, "0", "Digit0", CTRL | ALT, None).await;
      wait_until(&page, &bold_state("false", "null")).await;
      assert_eq!(count(&page, "h1, strong, b, [style]").await, 0);
      clear(&page).await;

      // Bold in a paragraph goes with one press.
      set_clipboard(&page, "AB*CD", Some("<p><b>AB*CD</b></p>")).await;
      press(&page, "v", "KeyV", CTRL, Some("Paste")).await;
      wait_until(&page, &format!("!!document.querySelector('{EDITOR} strong')")).await;
      press(&page, "a", "KeyA", CTRL, Some("SelectAll")).await;
      wait_until(&page, &bold_state("true", "null")).await;
      press(&page, "b", "KeyB", CTRL, None).await;
      wait_until(&page, &bold_state("false", "null")).await;
      assert_eq!(count(&page, "strong, b, [style]").await, 0);
      clear(&page).await;

      // Without formatting: nothing is read into what is on the clipboard, the line stays, and the
      // next normal paste is a normal one.
      set_clipboard(&page, "**plain**\nsecond **line**", Some("<b>rich</b>")).await;
      press(&page, "V", "KeyV", CTRL | SHIFT, Some("PasteAndMatchStyle")).await;
      wait_until(&page, &editor_text_contains("second **line**")).await;
      wait_until(&page, &editor_text_contains("**plain**")).await;
      assert_eq!(count(&page, "strong, b").await, 0);
      press(&page, "v", "KeyV", CTRL, Some("Paste")).await;
      wait_until(&page, &format!("!!document.querySelector('{EDITOR} strong')")).await;
      press(&page, "Enter", "Enter", 0, None).await;

      // Literal asterisks arrive as such, the normal paste's bold as bold.
      phone_ref
        .wait_until("the pasted text", |peer| {
          peer.texts(channel).iter().any(|text| {
            text.contains("rich**") && text.replace('\\', "").starts_with("**plain**\nsecond **line**")
          })
        })
        .await;
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

/// Puts `plain` (and `maybe_html`) on the browser's clipboard, as another app's copy does.
async fn set_clipboard(page: &Page, plain: &str, maybe_html: Option<&str>) {
  let script = format!(
    "(() => {{ document.addEventListener('copy', (event) => {{ event.preventDefault(); \
     event.clipboardData.setData('text/plain', {plain}); \
     const html = {html}; if (html) event.clipboardData.setData('text/html', html); }}, \
     {{ once: true }}); return document.execCommand('copy'); }})()",
    plain = serde_json::to_string(plain).unwrap(),
    html = serde_json::to_string(&maybe_html).unwrap(),
  );
  let params = EvaluateParams::builder()
    .expression(script)
    .user_gesture(true)
    .build()
    .unwrap();
  let copied: bool = page
    .evaluate_expression(params)
    .await
    .unwrap()
    .into_value()
    .unwrap();
  assert!(copied, "could not copy");
}

/// A key press; `maybe_command` is the editing command the browser binds to it, which DevTools
/// key events don't run by themselves.
async fn press(page: &Page, key: &str, code: &str, modifiers: i64, maybe_command: Option<&str>) {
  let key_code = match code {
    "Enter" => 13,
    code => i64::from(code.bytes().last().unwrap_or_default()),
  };
  for kind in [DispatchKeyEventType::KeyDown, DispatchKeyEventType::KeyUp] {
    let mut event = DispatchKeyEventParams::builder()
      .r#type(kind.clone())
      .key(key)
      .code(code)
      .modifiers(modifiers)
      .windows_virtual_key_code(key_code);
    if kind == DispatchKeyEventType::KeyDown {
      if let Some(command) = maybe_command {
        event = event.command(command);
      }
      if key == "Enter" {
        event = event.text("\r");
      }
    }
    page.execute(event.build().unwrap()).await.unwrap();
  }
}

async fn clear(page: &Page) {
  press(page, "a", "KeyA", CTRL, Some("SelectAll")).await;
  press(page, "Backspace", "Backspace", 0, Some("DeleteBackward")).await;
  wait_until(
    page,
    &format!("document.querySelector('{EDITOR}').textContent === ''"),
  )
  .await;
}

async fn count(page: &Page, selector: &str) -> u32 {
  page
    .evaluate(format!(
      "document.querySelector('{EDITOR}').querySelectorAll({}).length",
      serde_json::to_string(selector).unwrap()
    ))
    .await
    .unwrap()
    .into_value()
    .unwrap()
}

/// Whether the Bold button is pressed (`"true"`/`"false"`) and unavailable (`"true"`/`"null"`).
fn bold_state(pressed: &str, disabled: &str) -> String {
  format!(
    "(() => {{ const bold = document.querySelector(\"{BOLD}\"); \
     return bold.getAttribute('aria-pressed') === '{pressed}' \
     && String(bold.getAttribute('aria-disabled')) === '{disabled}'; }})()"
  )
}

fn editor_text_contains(needle: &str) -> String {
  format!(
    "document.querySelector('{EDITOR}').innerText.includes({})",
    serde_json::to_string(needle).unwrap()
  )
}

async fn wait_until(page: &Page, condition: &str) {
  let deadline = Instant::now() + WAIT;
  loop {
    let is_met = page
      .evaluate(condition)
      .await
      .ok()
      .and_then(|value| value.into_value::<bool>().ok())
      .unwrap_or(false);
    if is_met {
      return;
    }
    if Instant::now() >= deadline {
      let shown: String = page
        .evaluate(format!("document.querySelector('{EDITOR}').innerHTML"))
        .await
        .ok()
        .and_then(|value| value.into_value().ok())
        .unwrap_or_default();
      panic!("not met within {WAIT:?}: {condition}; the editor holds {shown}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}
