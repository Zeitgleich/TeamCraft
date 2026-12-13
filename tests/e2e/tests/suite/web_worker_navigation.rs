//! The core's worker and the browser's back/forward cache (#2407). A navigation that keeps the
//! page in the history puts it into the cache, which freezes the page and its worker, possibly
//! between two writes through an OPFS sync access handle; when Chrome then ended the frozen
//! worker (the next page of the app took the account's lock and evicted it, or the cache let it
//! go), the renderer crashed in the next write, or hung with the store's files locked. The page
//! now ends its worker itself on `pagehide`/`freeze` and starts a new one when it comes back
//! (`core_worker.rs`).
//!
//! - [`the_worker_survives_the_back_forward_cache`]: pages of the app replace each other
//!   (`location.href`) while the worker writes; the page goes to another site and comes back
//!   from the cache, where a new worker catches up; a second tab opens while the page waits in the
//!   cache. In Chromium, then the same in Firefox.
//! - [`the_worker_survives_loads_while_it_writes`]: the measurement behind #2407, ignored (run on
//!   purpose and many times, with `CHROME` naming the browser):
//!
//!   `scripts/e2e.sh --prebuilt-web -- web_worker_navigation --ignored --nocapture`
//!
//!   Prints `NAVIGATION crashed=<bool> stuck=<bool> loads=<n>` per run; `E2E_NAVIGATIONS` loads
//!   per run (20).

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::inspector::EventTargetCrashed;
use chromiumoxide::cdp::browser_protocol::page::EventBackForwardCacheNotUsed;
use chromiumoxide::page::Page;
use futures_util::{Stream, StreamExt as _};
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, web_dir};
use teamcraft_e2e::firefox::FirefoxSession;
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::stack::KEYCLOAK_URL;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::{ConversationId, UserId};

use crate::perf::{CoreAt, sign_in_and_unlock_with};
use crate::web::TEST_CSP;
use crate::web_calls_firefox::sign_in_in_firefox;

const PORT: u16 = 8084;
const WEB_ORIGIN: &str = "http://127.0.0.1:8084";
/// How long a load may take before it counts as stuck.
const LOAD_WAIT: Duration = Duration::from_secs(45);
/// Messages that arrive right before each load: the worker writes them as the page goes.
const BURST: usize = 8;
/// Pages of the app that replace each other in a run of the scenario.
const LOADS: usize = 4;
/// Counts the times the page came back from the back/forward cache (`pageshow` with `persisted`).
const COUNT_RESTORES: &str = "window.e2eRestores = 0; \
  addEventListener('pageshow', (event) => { if (event.persisted) window.e2eRestores += 1; }); true";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_worker_survives_the_back_forward_cache() {
  let Some(web_dir) = required_web_dir() else {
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
    stack.stop().await;
    return;
  };
  let (mut alice, carol, space) = carol_in_a_space(&stack).await;
  let page = browser.new_page("about:blank").await;
  sign_in_and_unlock_with(&page, WEB_ORIGIN, "carol", CoreAt::Worker).await;
  let channel = alice.client.create_channel(space, "busy").await.unwrap();
  alice.client.add_member(channel, carol).await.unwrap();
  let mut crashes = page.event_listener::<EventTargetCrashed>().await.unwrap();

  // Pages of the app replace each other while the worker writes: each goes into the cache, and
  // the next one, which takes the account's lock, evicts it.
  for load in 0..LOADS {
    let origin = time_origin(&page).await;
    burst(&mut alice, channel, &format!("load {load}")).await;
    page
      .evaluate(format!(
        "setTimeout(() => {{ location.href = '/c/{channel}?load={load}'; }}, 50)"
      ))
      .await
      .unwrap();
    wait_in(
      &page,
      &mut crashes,
      &format!("load {load} to show the app"),
      &format!(
        "performance.timeOrigin !== {origin} && !!document.body && document.body.innerText.includes('Activity')"
      ),
    )
    .await;
  }

  // To another site and back: the page comes back from the cache, and its new worker catches up
  // on what came meanwhile.
  let origin = time_origin(&page).await;
  page.evaluate(COUNT_RESTORES).await.unwrap();
  burst(&mut alice, channel, "away").await;
  leave_for_another_site(&page, &mut crashes).await;
  alice
    .client
    .send_text(channel, None, "sent while the page was away")
    .await
    .unwrap();
  // Chrome says why when it loads the page anew instead (`Page.backForwardCacheNotUsed`).
  let mut not_restored = page
    .event_listener::<EventBackForwardCacheNotUsed>()
    .await
    .unwrap();
  let is_restored = format!("performance.timeOrigin === {origin} && window.e2eRestores === 1");
  page.evaluate("history.back()").await.unwrap();
  tokio::select! {
    Some(event) = not_restored.next() => {
      let reasons: Vec<String> = event
        .not_restored_explanations
        .iter()
        .map(|explanation| format!("{:?} ({:?})", explanation.reason, explanation.r#type))
        .collect();
      panic!("the page didn't come back from the back/forward cache: {}", reasons.join(", "));
    },
    () = wait_in(
      &page,
      &mut crashes,
      "the page to come back from the back/forward cache",
      &is_restored,
    ) => {},
  }
  drop(not_restored);
  wait_in(
    &page,
    &mut crashes,
    "the page that came back to show what came meanwhile",
    "document.body.innerText.includes('sent while the page was away')",
  )
  .await;

  // Away again, and a second tab of the app while the page waits in the cache: it takes the
  // account's lock, which evicts the page, and opens the store.
  burst(&mut alice, channel, "second tab").await;
  leave_for_another_site(&page, &mut crashes).await;
  let second = browser.new_page(&format!("{WEB_ORIGIN}/c/{channel}")).await;
  let mut second_crashes = second.event_listener::<EventTargetCrashed>().await.unwrap();
  wait_in(
    &second,
    &mut second_crashes,
    "the second tab to show the channel",
    "document.body.innerText.includes('sent while the page was away')",
  )
  .await;
  // The first tab comes back to a page that was evicted: it loads anew, next to the second.
  page.evaluate("history.back()").await.unwrap();
  wait_in(
    &page,
    &mut crashes,
    "the first tab to load the app again",
    &format!("location.origin === '{WEB_ORIGIN}' && performance.timeOrigin !== {origin} && !!document.body && document.body.innerText.length > 0"),
  )
  .await;
  wait_in(
    &second,
    &mut second_crashes,
    "the second tab to keep the app",
    "document.body.innerText.includes('Activity')",
  )
  .await;

  browser.close().await;
  stack.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_worker_survives_the_back_forward_cache_in_firefox() {
  let Some(web_dir) = required_web_dir() else {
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
  let Some(mut firefox) = FirefoxSession::launch().await else {
    stack.stop().await;
    return;
  };
  let (mut alice, carol, space) = carol_in_a_space(&stack).await;
  let firefox_ref = &mut firefox;
  let outcome = FirefoxSession::outcome(async move {
    let firefox = firefox_ref;
    sign_in_in_firefox(firefox, WEB_ORIGIN, "carol", CoreAt::Worker).await;
    firefox.wait_for_text("Activity", LOAD_WAIT).await;
    let channel = alice.client.create_channel(space, "busy").await.unwrap();
    alice.client.add_member(channel, carol).await.unwrap();

    for load in 0..LOADS {
      let origin = firefox.evaluate("performance.timeOrigin").await;
      burst(&mut alice, channel, &format!("load {load}")).await;
      firefox
        .evaluate(&format!(
          "setTimeout(() => {{ location.href = '/c/{channel}?load={load}'; }}, 50); true"
        ))
        .await;
      firefox
        .wait_until(
          &format!("load {load} to show the app"),
          &format!(
            "performance.timeOrigin !== {origin} && !!document.body && document.body.innerText.includes('Activity')"
          ),
          LOAD_WAIT,
        )
        .await;
    }

    let origin = firefox.evaluate("performance.timeOrigin").await;
    firefox.evaluate(COUNT_RESTORES).await;
    burst(&mut alice, channel, "away").await;
    firefox
      .evaluate(&format!(
        "setTimeout(() => {{ location.href = '{}'; }}, 50); true",
        another_site()
      ))
      .await;
    firefox
      .wait_until(
        "the other site",
        &format!("location.origin === '{KEYCLOAK_URL}'"),
        LOAD_WAIT,
      )
      .await;
    alice
      .client
      .send_text(channel, None, "sent while the page was away")
      .await
      .unwrap();
    firefox.evaluate("history.back(); true").await;
    firefox
      .wait_until(
        "the app's page again",
        &format!("location.origin === '{WEB_ORIGIN}' && !!document.body"),
        LOAD_WAIT,
      )
      .await;
    // Whether Firefox kept the page in its cache is its own decision; either way the app works.
    let restores = firefox
      .evaluate(&format!(
        "performance.timeOrigin === {origin} ? window.e2eRestores : 0"
      ))
      .await;
    println!("FIREFOX restored_from_cache={restores}");
    firefox
      .wait_for_text("sent while the page was away", LOAD_WAIT)
      .await;

    // A second tab while the first one waits on another site.
    firefox
      .evaluate(&format!(
        "setTimeout(() => {{ location.href = '{}'; }}, 50); true",
        another_site()
      ))
      .await;
    firefox
      .wait_until(
        "the other site",
        &format!("location.origin === '{KEYCLOAK_URL}'"),
        LOAD_WAIT,
      )
      .await;
    let first = firefox.tab();
    firefox.open_tab(&format!("{WEB_ORIGIN}/c/{channel}")).await;
    firefox
      .wait_for_text("sent while the page was away", LOAD_WAIT)
      .await;
    firefox.use_tab(&first);
    firefox.evaluate("history.back(); true").await;
    firefox
      .wait_until(
        "the first tab to show the app again",
        &format!("location.origin === '{WEB_ORIGIN}' && !!document.body && document.body.innerText.length > 0"),
        LOAD_WAIT,
      )
      .await;
  })
  .await;
  firefox
    .screenshot_if_failed("worker-back-forward-cache-firefox", outcome)
    .await;
  firefox.close().await;
  stack.stop().await;
}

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
  let (mut alice, carol, space) = carol_in_a_space(&stack).await;
  let page = browser.new_page("about:blank").await;
  sign_in_and_unlock_with(&page, WEB_ORIGIN, "carol", CoreAt::Worker).await;
  let channel = alice.client.create_channel(space, "busy").await.unwrap();
  alice.client.add_member(channel, carol).await.unwrap();
  let mut crashes = page.event_listener::<EventTargetCrashed>().await.unwrap();
  let mut loads = 0;
  let mut has_crashed = false;
  let mut is_stuck = false;
  for load in 0..navigations {
    let origin = time_origin(&page).await;
    burst(&mut alice, channel, &format!("load {load}")).await;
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

/// Alice and Carol (the browser), both members of a space of Alice's.
async fn carol_in_a_space(stack: &Stack) -> (Peer, UserId, teamcraft_proto::SpaceId) {
  let alice = Peer::enroll(stack, "alice").await;
  drop(Peer::enroll(stack, "carol").await);
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(stack, &alice, "Space", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;
  (alice, carol, space)
}

/// Messages that arrive right before the page goes: the worker writes them as it does.
async fn burst(alice: &mut Peer, channel: ConversationId, label: &str) {
  for message in 0..BURST {
    alice
      .client
      .send_text(channel, None, &format!("{label} message {message}"))
      .await
      .unwrap();
  }
}

/// A page of another site (the identity provider's metadata): the app's page waits in the cache.
fn another_site() -> String {
  format!("{KEYCLOAK_URL}/realms/teamcraft-dev/.well-known/openid-configuration")
}

async fn leave_for_another_site(page: &Page, crashes: &mut (impl Stream<Item = impl Sized> + Unpin)) {
  page
    .evaluate(format!(
      "setTimeout(() => {{ location.href = '{}'; }}, 50)",
      another_site()
    ))
    .await
    .unwrap();
  wait_in(
    page,
    crashes,
    "the other site",
    &format!("location.origin === '{KEYCLOAK_URL}'"),
  )
  .await;
}

async fn time_origin(page: &Page) -> f64 {
  page
    .evaluate("performance.timeOrigin")
    .await
    .unwrap()
    .into_value()
    .unwrap()
}

/// Waits until `condition` holds in `page`; fails when its renderer crashes or after
/// [`LOAD_WAIT`] (a hung renderer answers nothing).
async fn wait_in(
  page: &Page,
  crashes: &mut (impl Stream<Item = impl Sized> + Unpin),
  what: &str,
  condition: &str,
) {
  let poll = async {
    let deadline = tokio::time::Instant::now() + LOAD_WAIT;
    while tokio::time::Instant::now() < deadline {
      let is_met = page
        .evaluate(condition)
        .await
        .ok()
        .and_then(|value| value.into_value::<bool>().ok())
        .unwrap_or(false);
      if is_met {
        return true;
      }
      tokio::time::sleep(Duration::from_millis(200)).await;
    }
    false
  };
  tokio::select! {
    _ = crashes.next() => panic!("the renderer crashed while waiting for {what}"),
    is_met = poll => {
      if !is_met {
        let text: String = page
          .evaluate("document.body ? document.body.innerText.slice(0, 1000) : ''")
          .await
          .ok()
          .and_then(|value| value.into_value().ok())
          .unwrap_or_default();
        panic!("waited in vain for {what} (stuck?); the page shows: {text}");
      }
    },
  }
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

fn required_web_dir() -> Option<std::path::PathBuf> {
  let maybe_dir = web_dir();
  if maybe_dir.is_none() {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
  }
  maybe_dir
}
