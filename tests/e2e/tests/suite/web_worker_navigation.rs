//! Chrome's renderer crash when a same-site navigation ends the core's worker in the middle of an
//! OPFS write (#2407): the page loads anew (`location.href`) right after messages arrived, while
//! the worker writes them. Measures the crash rate of whatever store the web build's worker runs on
//! (the encrypted SQLite store since store plan S6, the record log before). Ignored: a measurement,
//! run on purpose and many times, with `CHROME` naming the browser:
//!
//! `scripts/e2e.sh --prebuilt-web -- web_worker_navigation --ignored --nocapture`
//!
//! Prints `NAVIGATION crashed=<bool> stuck=<bool> loads=<n>` per run; `E2E_NAVIGATIONS` loads per run (20).

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::inspector::EventTargetCrashed;
use chromiumoxide::page::Page;
use futures_util::StreamExt as _;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, web_dir};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::UserId;

use crate::perf::{CoreAt, sign_in_and_unlock_with};
use crate::web::TEST_CSP;

const PORT: u16 = 8084;
const WEB_ORIGIN: &str = "http://127.0.0.1:8084";
/// How long a load may take before it counts as stuck.
const LOAD_WAIT: Duration = Duration::from_secs(45);
/// Messages that arrive right before each load: the worker writes them as the page goes.
const BURST: usize = 8;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement of #2407; run on purpose, many times"]
async fn the_worker_survives_loads_while_it_writes() {
  let Some(web_dir) = web_dir() else {
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  let navigations: usize = std::env::var("E2E_NAVIGATIONS")
    .ok()
    .and_then(|value| value.parse().ok())
    .unwrap_or(20);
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
  let mut alice = Peer::enroll(&stack, "alice").await;
  drop(Peer::enroll(&stack, "carol").await);
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(&stack, &alice, "Space", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;
  let page = browser.new_page("about:blank").await;
  sign_in_and_unlock_with(&page, WEB_ORIGIN, "carol", CoreAt::Worker).await;
  let channel = alice.client.create_channel(space, "busy").await.unwrap();
  alice.client.add_member(channel, carol).await.unwrap();
  let mut crashes = page.event_listener::<EventTargetCrashed>().await.unwrap();
  let mut loads = 0;
  let mut has_crashed = false;
  let mut is_stuck = false;
  for load in 0..navigations {
    let origin: f64 = page
      .evaluate("performance.timeOrigin")
      .await
      .unwrap()
      .into_value()
      .unwrap();
    for message in 0..BURST {
      alice
        .client
        .send_text(channel, None, &format!("load {load} message {message}"))
        .await
        .unwrap();
    }
    page
      .evaluate(format!(
        "setTimeout(() => {{ location.href = '/c/{channel}?load={load}'; }}, 50)"
      ))
      .await
      .unwrap();
    tokio::select! {
      _ = crashes.next() => {
        has_crashed = true;
        break;
      },
      is_loaded = loaded(&page, origin) => {
        if !is_loaded {
          eprintln!("load {load} didn't finish in time");
          is_stuck = true;
          break;
        }
        loads += 1;
      },
    }
  }
  println!("NAVIGATION crashed={has_crashed} stuck={is_stuck} loads={loads}");
  browser.close().await;
  stack.stop().await;
}

/// Whether a new page (another `performance.timeOrigin` than `before`) shows the app within
/// [`LOAD_WAIT`].
async fn loaded(page: &Page, before: f64) -> bool {
  let check = format!(
    "performance.timeOrigin !== {before} && !!document.body && document.body.innerText.includes('Activity')"
  );
  let deadline = tokio::time::Instant::now() + LOAD_WAIT;
  while tokio::time::Instant::now() < deadline {
    let is_loaded = page
      .evaluate(check.as_str())
      .await
      .ok()
      .and_then(|value| value.into_value::<bool>().ok())
      .unwrap_or(false);
    if is_loaded {
      return true;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
  false
}
