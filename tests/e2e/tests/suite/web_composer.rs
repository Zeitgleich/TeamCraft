//! The composer in the real page: what it holds survives a channel switch, a reload and a refusal by
//! the core (#2888), and the keys, popups, reply and thread next to it work, at desktop and phone
//! width.
//!
//! The core runs in its worker here: the page's requests to it are messages, so the test can have one
//! refused ([`BREAK_REQUESTS`]).

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::input::{DispatchKeyEventParams, DispatchKeyEventType};
use chromiumoxide::page::Page;
use teamcraft_core::store::LocalStore;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, prefer_mouse, web_dir};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::{ConversationId, Id, ThreadId, UserId};
use tokio::time::Instant;

use crate::pending_echo::type_into_composer;
use crate::perf::{CoreAt, sign_in_and_unlock_with};
use crate::web::{TEST_CSP, click_selector, shot, wait_for_element, wait_for_text};

const PORT: u16 = 8083;
const WEB_ORIGIN: &str = "http://127.0.0.1:8083";
const WAIT: Duration = Duration::from_secs(60);
const EDITOR: &str = "[data-composer=channel]";
const THREAD_EDITOR: &str = "[data-composer=thread]";
const GREETING: &str = "a message to answer";
const SHIFT: i64 = 8;

/// From now on the page's requests that name `window.__break` reach the worker as an action it does
/// not know, which it refuses like any failure of its own; with `window.__hold` they wait for
/// `__release()`.
const BREAK_REQUESTS: &str = r#"(() => {
  const post = Worker.prototype.postMessage;
  const held = [];
  window.__held = held;
  window.__release = () => { window.__hold = false; held.splice(0).forEach((send) => send()); };
  Worker.prototype.postMessage = function (message, ...rest) {
    const name = window.__break;
    const isHit = name && typeof message === 'string' && message.includes(`"action":"${name}"`);
    const sent = isHit && !window.__pass ? message.replace(`"action":"${name}"`, '"action":"refused_by_the_test"') : message;
    const send = () => post.call(this, sent, ...rest);
    if (isHit && window.__hold) held.push(send); else send();
  };
})()"#;

/// Drops a small text file on the composer, as a file manager does.
const DROP_FILE: &str = r"(() => {
  const transfer = new DataTransfer();
  transfer.items.add(new File(['dropped'], 'dropped.txt', { type: 'text/plain' }));
  const target = document.querySelector('[data-composer=channel]');
  for (const type of ['dragenter', 'dragover', 'drop'])
    target.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer }));
})()";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_composer_keeps_what_was_not_sent() {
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
  drop(Peer::enroll(&stack, "carol").await);
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(&stack, &alice, "Space", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;

  let alice_ref = &mut alice;
  browser
    .screenshot_on_failure("composer", |page| async move {
      prefer_mouse(&page).await;
      sign_in_and_unlock_with(&page, WEB_ORIGIN, "carol", CoreAt::Worker).await;
      let first = alice_ref.client.create_channel(space, "first").await.unwrap();
      let second = alice_ref.client.create_channel(space, "second").await.unwrap();
      for channel in [first, second] {
        alice_ref.client.add_member(channel, carol).await.unwrap();
      }
      let greeting = alice_ref.client.send_text(first, None, GREETING).await.unwrap();
      let greeting = alice_ref
        .store
        .message(first, greeting)
        .unwrap()
        .and_then(|message| message.maybe_server_id)
        .expect("the greeting was sent");
      let thread = ThreadId::from_snowflake(greeting.snowflake());
      page.goto(format!("{WEB_ORIGIN}/c/{first}")).await.unwrap();
      wait_for_text(&page, GREETING).await;

      a_draft_survives_a_switch_and_a_reload(&page).await;
      enter_sends_and_shift_enter_does_not(&page, alice_ref, first).await;
      popups_put_in_what_was_picked(&page).await;
      a_reply_quotes_and_the_last_message_can_be_edited(&page, alice_ref, first).await;
      a_thread_has_its_own_composer(&page, alice_ref, first, thread).await;
      a_dropped_file_waits_for_the_message(&page, alice_ref, first).await;

      page.evaluate(BREAK_REQUESTS).await.unwrap();
      a_refused_message_comes_back(&page, alice_ref, first).await;
      a_newer_text_wins_over_a_refused_one(&page).await;
      a_message_refused_after_leaving_is_the_draft_again(&page).await;
      send_later_settles_after_leaving(&page).await;
    })
    .await;
  browser.close().await;
  stack.stop().await;
}

async fn a_draft_survives_a_switch_and_a_reload(page: &Page) {
  type_into_composer(page, "half a thought").await;
  open_channel(page, "second").await;
  wait_for_editor(page, EDITOR, "").await;
  open_channel(page, "first").await;
  wait_for_editor(page, EDITOR, "half a thought").await;
  // The stored draft is written a moment after the last key.
  tokio::time::sleep(Duration::from_secs(2)).await;
  page.reload().await.unwrap();
  wait_for_editor(page, EDITOR, "half a thought").await;
}

async fn enter_sends_and_shift_enter_does_not(page: &Page, alice: &mut Peer, channel: ConversationId) {
  type_into_composer(page, "").await;
  press(page, "End", 0).await;
  press(page, "Enter", SHIFT).await;
  type_into_composer(page, "second line").await;
  wait_for_editor(page, EDITOR, "half a thought\nsecond line").await;
  press(page, "Enter", 0).await;
  wait_for_editor(page, EDITOR, "").await;
  alice
    .wait_until("the two lines", |peer| {
      peer
        .texts(channel)
        .iter()
        .any(|text| text == "half a thought\nsecond line")
    })
    .await;
}

async fn popups_put_in_what_was_picked(page: &Page) {
  type_into_composer(page, "@ali").await;
  wait_for_element(page, ".suggestions .suggestion").await;
  press(page, "Enter", 0).await;
  wait_until(
    page,
    &format!("document.querySelector('{EDITOR}').textContent.startsWith('@alice')"),
  )
  .await;
  clear(page).await;
  type_into_composer(page, ":thumbsu").await;
  wait_for_element(page, ".suggestions .suggestion").await;
  press(page, "Enter", 0).await;
  wait_until(
    page,
    &format!("document.querySelector('{EDITOR}').innerHTML.includes('👍')"),
  )
  .await;
  clear(page).await;
}

async fn a_reply_quotes_and_the_last_message_can_be_edited(
  page: &Page,
  alice: &mut Peer,
  channel: ConversationId,
) {
  start_reply(page).await;
  type_into_composer(page, "the answer").await;
  press(page, "Enter", 0).await;
  wait_until(page, "!document.querySelector('.reply-banner')").await;
  wait_until(
    page,
    "[...document.querySelectorAll('.msg-quote')].some(e => e.innerText.includes('a message to answer'))",
  )
  .await;
  alice.wait_for_text(channel, "the answer").await;
  type_into_composer(page, "").await;
  press(page, "ArrowUp", 0).await;
  wait_for_element(page, ".msg-edit textarea").await;
  wait_until(
    page,
    "document.querySelector('.msg-edit textarea').value === 'the answer'",
  )
  .await;
  press(page, "Escape", 0).await;
  wait_until(page, "!document.querySelector('.msg-edit')").await;
}

async fn a_thread_has_its_own_composer(
  page: &Page,
  alice: &mut Peer,
  channel: ConversationId,
  thread: ThreadId,
) {
  type_into_composer(page, "for the channel").await;
  focus_greeting(page).await;
  press(page, "t", 0).await;
  wait_for_element(page, THREAD_EDITOR).await;
  page
    .evaluate(format!("document.querySelector('{THREAD_EDITOR}').focus()"))
    .await
    .unwrap();
  let editor = page.find_element(THREAD_EDITOR).await.unwrap();
  editor.type_str("for the thread").await.unwrap();
  wait_for_editor(page, THREAD_EDITOR, "for the thread").await;
  wait_for_editor(page, EDITOR, "for the channel").await;
  shot(page, "composer-with-thread").await;
  press(page, "Enter", 0).await;
  wait_for_editor(page, THREAD_EDITOR, "").await;
  wait_for_editor(page, EDITOR, "for the channel").await;
  alice
    .wait_until("the thread's reply", |peer| {
      peer.thread_texts(channel, thread) == ["for the thread"]
    })
    .await;
  click_selector(page, ".thread-panel .panel-header .icon-btn:last-child").await;
  wait_until(page, &format!("!document.querySelector('{THREAD_EDITOR}')")).await;
  clear(page).await;
}

async fn a_dropped_file_waits_for_the_message(page: &Page, alice: &mut Peer, channel: ConversationId) {
  page.evaluate(DROP_FILE).await.unwrap();
  wait_for_chips(page, &["dropped.txt"]).await;
  type_into_composer(page, "with a file").await;
  press(page, "Enter", 0).await;
  wait_for_chips(page, &[]).await;
  alice.wait_for_text(channel, "with a file").await;
  // The next composer of the conversation doesn't find it in the draft.
  open_channel(page, "second").await;
  open_channel(page, "first").await;
  wait_for_chips(page, &[]).await;
}

async fn a_refused_message_comes_back(page: &Page, alice: &mut Peer, channel: ConversationId) {
  start_reply(page).await;
  page.evaluate(DROP_FILE).await.unwrap();
  wait_for_chips(page, &["dropped.txt"]).await;
  // Becomes bold as it is typed.
  let editor = type_into_composer(page, "").await;
  editor.type_str("**not** sent").await.unwrap();
  wait_for_editor(page, EDITOR, "**not** sent").await;
  refuse(page, "send_message", false).await;
  press(page, "Enter", 0).await;
  wait_for_element(page, ".toast").await;
  wait_for_editor(page, EDITOR, "**not** sent").await;
  wait_for_chips(page, &["dropped.txt"]).await;
  wait_for_element(page, ".reply-banner").await;
  assert_eq!(
    rows_with(page, "not sent").await,
    0,
    "the refused message has no row"
  );
  shot(page, "composer-refused").await;
  phone_shot(page, "composer-refused-phone").await;

  // The caret is behind the text, and the next try goes out with everything.
  refuse(page, "", false).await;
  editor.type_str("!").await.unwrap();
  wait_for_editor(page, EDITOR, "**not** sent!").await;
  press(page, "Enter", 0).await;
  wait_for_editor(page, EDITOR, "").await;
  wait_for_chips(page, &[]).await;
  wait_until(page, "!document.querySelector('.reply-banner')").await;
  wait_until(
    page,
    "[...document.querySelectorAll('[data-msg-id]')].some(r => r.innerText.includes('dropped.txt') && r.innerText.includes('sent') && r.querySelector('.msg-quote'))",
  )
  .await;
  // Its row shows before the core has it: the next step's refusal must not catch it.
  alice.wait_for_text(channel, "**not** sent!").await;
}

async fn a_newer_text_wins_over_a_refused_one(page: &Page) {
  refuse(page, "send_message", true).await;
  type_into_composer(page, "the refused one").await;
  press(page, "Enter", 0).await;
  wait_for_editor(page, EDITOR, "").await;
  wait_until(page, "window.__held.length > 0").await;
  type_into_composer(page, "the next one").await;
  page.evaluate("window.__release()").await.unwrap();
  wait_until(
    page,
    "![...document.querySelectorAll('[data-msg-id]')].some(r => r.innerText.includes('the refused one'))",
  )
  .await;
  wait_for_editor(page, EDITOR, "the next one").await;
  refuse(page, "", false).await;
  clear(page).await;
}

async fn a_message_refused_after_leaving_is_the_draft_again(page: &Page) {
  refuse(page, "send_message", true).await;
  type_into_composer(page, "left too early").await;
  press(page, "Enter", 0).await;
  wait_until(page, "window.__held.length > 0").await;
  open_channel(page, "second").await;
  page.evaluate("window.__release()").await.unwrap();
  tokio::time::sleep(Duration::from_secs(1)).await;
  wait_for_editor(page, EDITOR, "").await;
  open_channel(page, "first").await;
  wait_for_editor(page, EDITOR, "left too early").await;
  // Nor did a file stay in the draft that went out before.
  wait_for_chips(page, &[]).await;
  refuse(page, "", false).await;
  clear(page).await;
}

/// The answer to "Send later" comes after the user left: the page stays alive and the text is not
/// left behind as the draft, nor its reply for the next message.
async fn send_later_settles_after_leaving(page: &Page) {
  start_reply(page).await;
  type_into_composer(page, "for tomorrow").await;
  tokio::time::sleep(Duration::from_secs(1)).await;
  page
    .evaluate("window.__pass = true; window.__break = 'schedule_message'; window.__hold = true")
    .await
    .unwrap();
  click_selector(page, ".send-menu-btn").await;
  wait_for_element(page, ".send-later-hint").await;
  wait_until(
    page,
    "(() => { const items = [...document.querySelectorAll('.send-later-hint ~ .menu-item:not(:disabled)')]; \
     if (items.length < 2) return false; items[0].click(); return true; })()",
  )
  .await;
  wait_until(page, "window.__held.length > 0").await;
  open_channel(page, "second").await;
  page.evaluate("window.__release()").await.unwrap();
  tokio::time::sleep(Duration::from_secs(4)).await;
  open_channel(page, "first").await;
  wait_for_editor(page, EDITOR, "").await;
  wait_for_text(page, GREETING).await;
  wait_until(page, "!document.querySelector('.reply-banner')").await;
}

/// The page's next `action`s are refused, after `__release()` if `is_held`; none with `""`.
async fn refuse(page: &Page, action: &str, is_held: bool) {
  page
    .evaluate(format!("window.__break = {action:?}; window.__hold = {is_held}"))
    .await
    .unwrap();
}

async fn open_channel(page: &Page, name: &str) {
  wait_until(
    page,
    &format!(
      "(() => {{ const row = [...document.querySelectorAll('.sidebar button')].find(e => e.innerText.trim().startsWith({name:?})); \
       if (!row) return false; row.click(); return true; }})()"
    ),
  )
  .await;
  wait_until(
    page,
    &format!("(document.querySelector('.channel-header')?.innerText ?? '').includes({name:?})"),
  )
  .await;
  wait_for_element(page, EDITOR).await;
}

async fn start_reply(page: &Page) {
  focus_greeting(page).await;
  press(page, "r", 0).await;
  wait_for_element(page, ".reply-banner").await;
}

async fn focus_greeting(page: &Page) {
  wait_until(
    page,
    &format!(
      "(() => {{ const row = [...document.querySelectorAll('[data-msg-id]')].find(r => r.innerText.includes({GREETING:?})); \
       if (!row) return false; row.focus(); return document.activeElement === row; }})()"
    ),
  )
  .await;
}

async fn press(page: &Page, key: &str, modifiers: i64) {
  let (code, key_code) = match key {
    "Enter" => ("Enter".to_owned(), 13),
    "Escape" => ("Escape".to_owned(), 27),
    "End" => ("End".to_owned(), 35),
    "ArrowUp" => ("ArrowUp".to_owned(), 38),
    letter => {
      let upper = letter.to_uppercase();
      (
        format!("Key{upper}"),
        i64::from(upper.bytes().next().unwrap_or_default()),
      )
    },
  };
  for kind in [DispatchKeyEventType::KeyDown, DispatchKeyEventType::KeyUp] {
    let mut event = DispatchKeyEventParams::builder()
      .r#type(kind.clone())
      .key(key)
      .code(code.clone())
      .modifiers(modifiers)
      .windows_virtual_key_code(key_code);
    if key == "Enter" && kind == DispatchKeyEventType::KeyDown {
      event = event.text("\r");
    }
    page.execute(event.build().unwrap()).await.unwrap();
  }
}

async fn clear(page: &Page) {
  page
    .evaluate(format!(
      "document.querySelector('{EDITOR}').focus(); document.execCommand('selectAll'); document.execCommand('delete')"
    ))
    .await
    .unwrap();
  wait_for_editor(page, EDITOR, "").await;
}

/// Waits until the editor shows `text`; bold is written `**so**`.
async fn wait_for_editor(page: &Page, editor: &str, text: &str) {
  wait_until(
    page,
    &format!(
      "(() => {{ const el = document.querySelector('{editor}'); if (!el) return false; \
       const copy = el.cloneNode(true); copy.querySelectorAll('strong').forEach(b => b.replaceWith(`**${{b.textContent}}**`)); \
       copy.querySelectorAll('br').forEach(b => b.replaceWith('\\n')); \
       const lines = [...copy.children].some(c => /^(P|DIV)$/.test(c.tagName)) ? [...copy.children].map(c => c.textContent).join('\\n') : copy.textContent; \
       return lines.replaceAll('\\u200b', '').replaceAll('\\u00a0', ' ').trim() === {}; }})()",
      serde_json::to_string(text).unwrap()
    ),
  )
  .await;
}

async fn wait_for_chips(page: &Page, names: &[&str]) {
  wait_until(
    page,
    &format!(
      "JSON.stringify([...document.querySelectorAll('.attachment-chips .chip-name')].map(e => e.textContent)) === {:?}",
      serde_json::to_string(names).unwrap()
    ),
  )
  .await;
}

async fn rows_with(page: &Page, text: &str) -> u32 {
  page
    .evaluate(format!(
      "[...document.querySelectorAll('[data-msg-id]')].filter(r => r.innerText.includes({text:?})).length"
    ))
    .await
    .unwrap()
    .into_value()
    .unwrap()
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
        .evaluate(format!(
          "document.querySelector('{EDITOR}')?.innerHTML + ' | ' + document.body.innerText.slice(0, 1500)"
        ))
        .await
        .ok()
        .and_then(|value| value.into_value().ok())
        .unwrap_or_default();
      panic!("not met within {WAIT:?}: {condition}; the page shows {shown}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// A picture at phone width, then back to the desktop's.
async fn phone_shot(page: &Page, name: &str) {
  use chromiumoxide::cdp::browser_protocol::emulation::{
    ClearDeviceMetricsOverrideParams, SetDeviceMetricsOverrideParams,
  };
  page
    .execute(SetDeviceMetricsOverrideParams::new(390, 844, 2.0, false))
    .await
    .unwrap();
  tokio::time::sleep(Duration::from_millis(700)).await;
  shot(page, name).await;
  page
    .execute(ClearDeviceMetricsOverrideParams::default())
    .await
    .unwrap();
  tokio::time::sleep(Duration::from_millis(300)).await;
}
