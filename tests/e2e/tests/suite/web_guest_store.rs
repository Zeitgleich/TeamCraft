//! A meeting guest's store in the browser (docs/unread-model.md §9, store plan S7; e2ee.md §9.1):
//! the guest's core opens the encrypted SQLite store in the page, on its IndexedDB mirror. The page
//! dies right after the guest's device was set up (keys, key packages and the device certificate,
//! flushed by the write barrier before the server heard of them), and the reloaded page finds the
//! device; a second tab of the same guest follows the first (§9.4's Web Lock), never opens the
//! store itself, and takes it over once the first tab is gone.
//!
//! `measure_guest_time_to_lobby` (ignored) times a guest's first visit: the lobby, and the knock
//! until the device is ready. Run it against a web build of `main` and of the branch
//! (`E2E_WEB_DIR`), alone: `-- --ignored --nocapture measure_guest_time_to_lobby`.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::emulation::{
  ClearDeviceMetricsOverrideParams, SetDeviceMetricsOverrideParams,
};
use chromiumoxide::cdp::browser_protocol::page::CrashParams;
use chromiumoxide::page::Page;
use reqwest::StatusCode;
use serde_json::{Value, json};
use teamcraft_e2e::browser::{BrowserSession, web_dir};
use teamcraft_e2e::call::SfuIdentity;
use teamcraft_e2e::{Mailpit, Peer, Stack, UserTokens};
use teamcraft_proto::MeetingId;

use crate::web::{TEST_CSP, body_text, click_text, type_until_kept, wait_for_element, wait_for_text};
use crate::web_calls::console_log;

const MEETING_LENGTH_MS: i64 = 60 * 60_000;
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
/// What the guest's core logs once it opened its store (`web_core::open_store`).
const STORE_OPENED: &str = "opened the local store";
const WAITING: &str = "Waiting for someone to let you in";
/// The guest page's text for a device it lost (`guest-setup-failed`).
const SETUP_FAILED: &str = "could not set up encryption for this meeting";
/// Guests per run of the measurement and way of knocking.
const MEASURED_VISITS: usize = 5;
/// How long a measured guest who doesn't knock at once stays in the lobby first.
const THINK_TIME: Duration = Duration::from_secs(3);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guests_device_survives_a_crash_and_a_second_tab_follows() {
  let Some(env) = Env::start().await else {
    return;
  };
  let Some(browser) = BrowserSession::launch().await else {
    env.stack.stop().await;
    return;
  };
  let first = browser.page.clone();
  let first_console = console_log(&first).await;
  let (stack, lobby, origin) = (&env.stack, &env.lobby, env.stack.base_url.clone());
  let first_console_ref = &first_console;
  browser
    .screenshot_on_failure("guest-store-crash", |page| async move {
      expect_the_device_question_whole_on_a_phone(&page, &origin, &lobby.link).await;
      knock(&page, &origin, &lobby.link, "Gus").await;
      let fingerprint = lobby.device_fingerprint(stack).await;
      expect_store_opened_in_the_page(first_console_ref);

      // The device's keys were flushed before the server heard of the device: the page dies now
      // and the reloaded one still has them, so the guest keeps its place.
      let address = page.url().await.unwrap().unwrap();
      assert!(address.contains("#r="), "no resume key in {address}");
      drop(page.execute(CrashParams::default()).await);
      page.goto(address).await.unwrap();
      wait_for_text(&page, WAITING).await;
      assert!(!body_text(&page).await.contains(SETUP_FAILED));
      assert_eq!(lobby.device_fingerprint(stack).await, fingerprint);
    })
    .await;

  // A second tab of the same guest (a duplicated tab: same address, same session storage).
  let session_storage: String = first
    .evaluate("JSON.stringify(Object.assign({}, sessionStorage))")
    .await
    .unwrap()
    .into_value()
    .unwrap();
  let address = first.url().await.unwrap().unwrap();
  let second = browser.new_page(&format!("{}/healthz", env.stack.base_url)).await;
  let second_console = console_log(&second).await;
  second
    .evaluate(format!(
      "(() => {{ const saved = {session_storage}; for (const key of Object.keys(saved)) \
       sessionStorage.setItem(key, saved[key]); }})()"
    ))
    .await
    .unwrap();
  second.goto(address).await.unwrap();
  wait_for_text(&second, WAITING).await;
  assert!(
    !logged(&second_console, STORE_OPENED),
    "the second tab opened the store the first one holds"
  );

  // The first tab goes: the second takes the store over and opens it.
  first.close().await.unwrap();
  let deadline = Instant::now() + SETUP_TIMEOUT;
  while !logged(&second_console, STORE_OPENED) {
    assert!(
      Instant::now() < deadline,
      "the second tab never took the store over"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
  assert!(!body_text(&second).await.contains(SETUP_FAILED));
  browser.close().await;
  env.stack.stop().await;
}

/// A guest's first visit, each in a browser that never saw the app: from opening the link until the
/// lobby shows (`#guest-name`), and from "Join now" until the server lists the guest's device, for
/// a guest who knocks at once and for one who knocks after [`THINK_TIME`] (setting up the camera,
/// typing the name), by which the lobby's prefetched modules have loaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement; run alone against the web builds to compare"]
async fn measure_guest_time_to_lobby() {
  let Some(env) = Env::start().await else {
    return;
  };
  let mut lobby_ms = Vec::new();
  let mut at_once_ms = Vec::new();
  let mut later_ms = Vec::new();
  for visit in 0..2 * MEASURED_VISITS {
    let browser = BrowserSession::launch().await.unwrap();
    let page = browser.page.clone();
    pin_english(&page, &env.stack.base_url).await;
    let opened = Instant::now();
    page.goto(env.lobby.link.clone()).await.unwrap();
    wait_for_element(&page, "#guest-name").await;
    lobby_ms.push(millis(opened));
    let is_at_once = visit % 2 == 0;
    if !is_at_once {
      tokio::time::sleep(THINK_TIME).await;
    }
    type_until_kept(&page, "#guest-name", &format!("Guest {visit}")).await;
    let knocked = Instant::now();
    click_text(&page, "Join now").await;
    env.lobby.wait_for_devices(&env.stack, visit + 1).await;
    if is_at_once {
      at_once_ms.push(millis(knocked));
    } else {
      later_ms.push(millis(knocked));
    }
    browser.close().await;
  }
  eprintln!(
    "MEASURE guest first visit: lobby shows {:.0} ms (median of {}, {lobby_ms:.0?}); knock to device \
     ready, at once {:.0} ms ({at_once_ms:.0?}), after {THINK_TIME:?} {:.0} ms ({later_ms:.0?})",
    median(&lobby_ms),
    lobby_ms.len(),
    median(&at_once_ms),
    median(&later_ms)
  );
  env.stack.stop().await;
}

/// The stack with meetings and the web build, an organizer, and a meeting with a lobby.
struct Env {
  stack: Stack,
  lobby: Lobby,
  _organizer: Peer,
}

/// The meeting a guest knocks at: its link and the organizer's view of its lobby.
struct Lobby {
  link: String,
  path: String,
  tokens: UserTokens,
}

impl Env {
  async fn start() -> Option<Self> {
    let Some(web_dir) = web_dir() else {
      let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
      assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
      eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
      return None;
    };
    let SfuIdentity {
      certificate_pem: certificate,
      key_pem: key,
      sha256_hex: sha256,
    } = SfuIdentity::generate();
    let stack = Stack::builder()
      .with_meetings()
      .with_calls()
      .with_sfu_identity(certificate, key, sha256)
      .with_web_dir(web_dir)
      .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
      .start()
      .await?;
    let alice = Peer::enroll(&stack, "alice").await;
    let address = format!("gus-{}@example.org", alice.client.device_id());
    let starts_at = now_ms() - 60_000;
    let meeting = stack
      .post(
        &alice.tokens,
        "/meetings",
        json!({
          "title": "Customer call", "starts_at": starts_at, "ends_at": starts_at + MEETING_LENGTH_MS,
          "has_lobby": true,
          "invitees": [{"kind": "external", "email": address, "name": "Gus"}],
        }),
      )
      .await
      .expect(StatusCode::CREATED);
    let meeting_id: MeetingId = meeting.id().parse().unwrap();
    let mail = Mailpit::new()
      .wait_for_mail_to(&address, Duration::from_secs(20))
      .await;
    let link = mail
      .text
      .split_whitespace()
      .find(|word| word.contains("/meeting/"))
      .unwrap_or_else(|| panic!("no meeting link in the mail:\n{}", mail.text))
      .to_owned();
    let lobby = Lobby {
      link,
      path: format!("/meetings/{meeting_id}/lobby"),
      tokens: alice.tokens.clone(),
    };
    Some(Self {
      stack,
      lobby,
      _organizer: alice,
    })
  }
}

impl Lobby {
  /// The key fingerprint the lobby's only guest knocked with, once the guest's device is ready.
  async fn device_fingerprint(&self, stack: &Stack) -> String {
    let entries = self.wait_for_devices(stack, 1).await;
    entries[0]["knock_fingerprint"].as_str().unwrap().to_owned()
  }

  /// The lobby's entries once `count` guests have their device ready.
  async fn wait_for_devices(&self, stack: &Stack, count: usize) -> Vec<Value> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
      let lobby = stack.get(&self.tokens, &self.path).await.expect(StatusCode::OK);
      let entries = lobby.body["entries"].as_array().cloned().unwrap_or_default();
      let ready = entries
        .iter()
        .filter(|entry| entry["has_device"] == true && entry["knock_fingerprint"].is_string())
        .count();
      if ready >= count {
        return entries;
      }
      assert!(
        Instant::now() < deadline,
        "the guest's device never got ready: {}",
        lobby.body
      );
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
  }
}

/// The guest opens the meeting link and knocks under `name`.
async fn knock(page: &Page, origin: &str, link: &str, name: &str) {
  pin_english(page, origin).await;
  page.goto(link).await.unwrap();
  wait_for_element(page, "#guest-name").await;
  type_until_kept(page, "#guest-name", name).await;
  click_text(page, "Join now").await;
  wait_for_text(page, WAITING).await;
}

/// Before the browser asks for the camera, the page does; its tile has a video's shape, and on the
/// narrowest phone that cut "Continue without" off.
async fn expect_the_device_question_whole_on_a_phone(page: &Page, origin: &str, link: &str) {
  pin_english(page, origin).await;
  page
    .execute(SetDeviceMetricsOverrideParams::new(320, 640, 2.0, true))
    .await
    .unwrap();
  page.goto(link).await.unwrap();
  wait_for_element(page, ".prejoin-access-actions .btn:last-child").await;
  let hidden_px = page
    .evaluate(
      "(() => { const tile = document.querySelector('.prejoin-access').getBoundingClientRect(); \
       const skip = document.querySelector('.prejoin-access-actions .btn:last-child').getBoundingClientRect(); \
       const title = document.querySelector('#prejoin-access-title').getBoundingClientRect(); \
       return Math.ceil(Math.max(skip.bottom - tile.bottom, tile.top - title.top, 0)); })()",
    )
    .await
    .unwrap()
    .into_value::<u32>()
    .unwrap();
  assert_eq!(hidden_px, 0, "the tile cuts its question or buttons off");
  page
    .execute(ClearDeviceMetricsOverrideParams::default())
    .await
    .unwrap();
}

/// The UI follows the browser language; pin English (same origin, before the app loads).
async fn pin_english(page: &Page, origin: &str) {
  page.goto(format!("{origin}/healthz")).await.unwrap();
  page
    .evaluate("localStorage.setItem('teamcraft.locale', 'en')")
    .await
    .unwrap();
}

fn expect_store_opened_in_the_page(console: &Arc<Mutex<Vec<String>>>) {
  let lines = console.lock().unwrap();
  assert!(
    lines
      .iter()
      .any(|line| line.contains(STORE_OPENED) && line.contains("Page")),
    "the guest's store didn't open in the page: {lines:#?}"
  );
}

fn logged(console: &Arc<Mutex<Vec<String>>>, needle: &str) -> bool {
  console.lock().unwrap().iter().any(|line| line.contains(needle))
}

fn millis(since: Instant) -> f64 {
  since.elapsed().as_secs_f64() * 1000.0
}

fn median(runs: &[f64]) -> f64 {
  let mut sorted = runs.to_vec();
  sorted.sort_by(f64::total_cmp);
  sorted[sorted.len() / 2]
}

fn now_ms() -> i64 {
  let now = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
  i64::try_from(now.as_millis()).unwrap_or(i64::MAX)
}
