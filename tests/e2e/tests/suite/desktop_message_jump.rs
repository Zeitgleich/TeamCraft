//! A search hit opens at the message in the Linux desktop app too (#2829): the client core runs in
//! the shell there and WebKit lays the page out, so answers and frames come in another order than in
//! the browser of `web_message_jump.rs`, which holds the full set of ways and delays.
//!
//! Needs the desktop app (tests/e2e/README.md, "The desktop app").

use std::time::{Duration, Instant};

use serde_json::json;
use teamcraft_e2e::desktop::{DesktopApp, DesktopSession};
use teamcraft_e2e::{Peer, Stack};

use crate::desktop_perf::sign_in_and_unlock;
use crate::web_message_jump::{FAR_BACK, Jump, NEAR_THE_START, RECORDER, write_history};

/// How often each hit is opened, every time in a page that has read nothing yet.
const RUNS: usize = 6;
const WAIT: Duration = Duration::from_secs(60);
/// Until the app has caught up with the conversation and its search finds the hits.
const CATCH_UP_WAIT: Duration = Duration::from_secs(180);
/// The list has to stand still at the message this long, within [`JUMP_DEADLINE`].
const STILL_MS: u32 = 1_200;
const JUMP_DEADLINE: Duration = Duration::from_secs(8);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_search_hit_opens_in_view_the_first_time_in_the_desktop_app() {
  // Boxed: the scenario's future is large in a debug build.
  Box::pin(scenario()).await;
}

async fn scenario() {
  let Some(session) = DesktopSession::start("jump").await else {
    return;
  };
  let Some(stack) = Stack::builder()
    .with_env("TEAMCRAFT_SECURITY__RATE_LIMITS__IS_ENABLED", "false")
    .start()
    .await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let carol = Peer::enroll(&stack, "carol").await.user_id();
  let dm = alice.client.open_dm(carol).await.unwrap();

  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;
  // Once Alice's client took the app's new device into the conversation's encryption.
  let deadline = Instant::now() + WAIT;
  loop {
    alice.pump().await;
    if alice
      .client
      .send_text(dm, None, "before the history")
      .await
      .is_ok()
    {
      break;
    }
    assert!(Instant::now() < deadline, "Alice could not write to the chat");
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
  app.wait_for_text("before the history", WAIT).await.unwrap();
  write_history(&mut alice, dm).await;

  let mut failures = Vec::new();
  for run in 0..RUNS {
    for (_, word) in [FAR_BACK, NEAR_THE_START] {
      let jump = open_first_time(&mut app, word).await;
      eprintln!("desktop, run {run}, {word:?}: {jump:?}");
      if !jump.is_at_message(true) {
        failures.push(format!("run {run}, {word:?}"));
      }
    }
  }
  eprintln!(
    "{} of {} opened at the message",
    2 * RUNS - failures.len(),
    2 * RUNS
  );
  assert!(failures.is_empty(), "not at the message: {failures:#?}");
  app.quit().await.unwrap();
}

/// Loads the page anew, so it has read nothing of the conversation, and opens the hit for `word`.
async fn open_first_time(app: &mut DesktopApp, word: &str) -> Jump {
  app
    .evaluate("window.__isOldPage = true; location.assign('/search'); 1")
    .await
    .unwrap();
  wait_until(
    app,
    "!window.__isOldPage && !!document.querySelector('#search-input')",
    WAIT,
  )
  .await;
  app.fill("#search-input", word).await.unwrap();
  let button = ".hit-actions button:nth-of-type(1)";
  wait_until(
    app,
    &format!("!!document.querySelector({button:?})"),
    CATCH_UP_WAIT,
  )
  .await;
  app
    .evaluate(&format!(
      "{RECORDER}('.message-list', {word:?}); document.querySelector({button:?}).click(); 1"
    ))
    .await
    .unwrap();
  let deadline = Instant::now() + JUMP_DEADLINE;
  let is_done = format!("window.__jump.landed_ms !== null && window.__jump.still_ms > {STILL_MS}");
  while Instant::now() < deadline && app.evaluate(&is_done).await.unwrap() != json!(true) {
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  // Without the list on screen there is nothing to judge.
  wait_until(app, "!!document.querySelector('.message-list')", WAIT).await;
  let raw = app.evaluate("JSON.stringify(window.__jump)").await.unwrap();
  Jump::from_json(raw.as_str().unwrap())
}

async fn wait_until(app: &mut DesktopApp, condition: &str, timeout: Duration) {
  let deadline = Instant::now() + timeout;
  // A page on its way to the next one answers nothing.
  while app.evaluate(condition).await.ok() != Some(json!(true)) {
    assert!(
      Instant::now() < deadline,
      "never true: {condition}; the page shows {:?}",
      app.text().await
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}
