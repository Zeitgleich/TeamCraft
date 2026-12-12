//! Pushes for a member whose store is the encrypted SQLite store (store plans S6 and S7): the service
//! worker installs without SQLite and reads such a store with its push code with SQLite, a file of
//! the release it loads only for that account. Through the worker's `push_store_probe`, which picks
//! and loads the code as a push does and opens the store with it:
//!
//! - with the core in the page, the copy of the page's IndexedDB mirror is read;
//! - the core in its worker moves the store from the mirror into its pool on OPFS (one home), and
//!   the pool's copy is read, the code fetched on demand by a worker that never had it, and ready at
//!   once once the page asked for it (`push_store_moved`); the times are printed;
//! - without the code (gone from the server) it doesn't load, and a push takes the generic
//!   notification (headless Chrome grants no notifications to show it here).

use std::path::{Path, PathBuf};
use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::network::ClearBrowserCacheParams;
use chromiumoxide::cdp::browser_protocol::service_worker::{EnableParams, StopAllWorkersParams};
use chromiumoxide::page::Page;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, web_dir};
use teamcraft_e2e::{Peer, Stack};

use crate::perf::{CoreAt, sign_in_and_unlock_with};
use crate::web::{TEST_CSP, wait_for_text};

const PORT: u16 = 8085;
const WEB_ORIGIN: &str = "http://127.0.0.1:8085";
/// The push code with SQLite in the build (teamcraft-push-sql).
const PUSH_SQL_WASM: &str = "teamcraft-push-sql_bg.wasm";
const WAIT: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pushes_read_the_store_where_it_lives() {
  let Some(built) = web_dir() else {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "no web build: run tests/e2e/web/build.sh");
    eprintln!("skipping: no web build (tests/e2e/web/build.sh)");
    return;
  };
  // A copy, so the push code can go missing without touching the build.
  let web = std::env::temp_dir().join(format!("teamcraft-e2e-push-sql-{}", std::process::id()));
  copy_dir(&built, &web);
  let _turn = lease_web_port(PORT).await;
  let Some(stack) = Stack::builder()
    .with_port(PORT)
    .with_web_dir(web.clone())
    .with_env("TEAMCRAFT_WEB__CONTENT_SECURITY_POLICY", TEST_CSP)
    .start()
    .await
  else {
    return;
  };
  let Some(browser) = BrowserSession::launch().await else {
    return;
  };
  drop(Peer::enroll(&stack, "carol").await);
  let web_ref = &web;
  browser
    .screenshot_on_failure("push-sql", |page| async move {
      // The core in the page: the store in the page's IndexedDB mirror.
      sign_in_and_unlock_with(&page, WEB_ORIGIN, "carol", CoreAt::Page).await;
      let in_page = probe(&page).await;
      assert_eq!(
        (in_page.kind.as_str(), in_page.ready),
        ("sql", true),
        "{in_page:?}"
      );
      assert!(has_page_store(&page).await, "the mirror holds the store");

      // The core in its worker: the store moves from the mirror into the pool on its start, and the
      // app opens on it without setting the device up again.
      // Reloaded through the protocol, which waits for the new page: a reload from a script left
      // the old page to answer "Activity", and the next look ran into the navigation ("Cannot find
      // context with specified id").
      page
        .evaluate("localStorage.setItem('teamcraft.coreWorker', '1')")
        .await
        .unwrap();
      page.reload().await.unwrap();
      wait_for_text(&page, "Activity").await;
      wait_until_moved(&page).await;
      assert!(!has_page_store(&page).await, "the mirror was emptied");

      // A worker that never had the push code with SQLite fetches it within the push.
      stop_service_workers(&page).await;
      let on_demand = probe(&page).await;
      assert_eq!(
        (on_demand.kind.as_str(), on_demand.ready),
        ("sql", true),
        "{on_demand:?}"
      );
      let again = probe(&page).await;

      // Asked for ahead (the page does so once the store moved): the push finds it ready.
      stop_service_workers(&page).await;
      let prefetched = prefetch(&page).await;
      assert!(prefetched.contains("\"ready\":true"), "{prefetched}");
      let after_prefetch = probe(&page).await;
      assert_eq!(after_prefetch.kind, "sql", "{after_prefetch:?}");
      println!(
        "PUSH_SQL first push: on demand {} ms, after the prefetch {} ms, the code loaded {} ms",
        on_demand.ms, after_prefetch.ms, again.ms
      );

      // Without the code a push can't read the store: `showPush` then shows "new message" (the
      // app shows the message when opened). The probe takes the same way a push does.
      let gone = web_ref.join(format!("{PUSH_SQL_WASM}.gone"));
      std::fs::rename(web_ref.join(PUSH_SQL_WASM), &gone).unwrap();
      // A development build's worker fetches the code over HTTP: not from the browser's cache.
      page.execute(ClearBrowserCacheParams::default()).await.unwrap();
      stop_service_workers(&page).await;
      let missing = probe(&page).await;
      assert!(!missing.ready, "{missing:?}");
      std::fs::rename(&gone, web_ref.join(PUSH_SQL_WASM)).unwrap();
    })
    .await;
  browser.close().await;
  stack.stop().await;
  let _ = std::fs::remove_dir_all(&web);
}

/// What the worker's `push_store_probe` answered.
#[derive(Debug)]
struct Probe {
  kind: String,
  ready: bool,
  /// Why the code didn't load, shown when an assertion fails.
  #[allow(dead_code, reason = "read through Debug in assertion messages")]
  reason: String,
  ms: u64,
}

async fn probe(page: &Page) -> Probe {
  let answer: serde_json::Value =
    serde_json::from_str(&ask_worker(page, "push_store_probe", "push_store").await).unwrap();
  Probe {
    kind: answer["kind"].as_str().unwrap_or_default().to_owned(),
    ready: answer["ready"].as_bool().unwrap_or(false),
    reason: answer["reason"].as_str().unwrap_or_default().to_owned(),
    ms: answer["ms"].as_u64().unwrap_or(0),
  }
}

async fn prefetch(page: &Page) -> String {
  ask_worker(page, "push_store_moved", "push_sql").await
}

/// Posts `{ type: request }` to the active service worker and waits for its `{ type: answer }`.
async fn ask_worker(page: &Page, request: &str, answer: &str) -> String {
  let script = format!(
    "(async () => {{
      const registration = await navigator.serviceWorker.ready;
      return await new Promise((resolve) => {{
        const listen = (event) => {{
          if (event.data && event.data.type === '{answer}') {{
            navigator.serviceWorker.removeEventListener('message', listen);
            resolve(JSON.stringify(event.data));
          }}
        }};
        navigator.serviceWorker.addEventListener('message', listen);
        registration.active.postMessage({{ type: '{request}' }});
      }});
    }})()"
  );
  tokio::time::timeout(WAIT, page.evaluate(script))
    .await
    .expect("the service worker answers")
    .unwrap()
    .into_value()
    .unwrap()
}

/// Waits until the account's store has its SQL pool on OPFS.
async fn wait_until_moved(page: &Page) {
  let script = "(async () => {
    try {
      const pools = await (await navigator.storage.getDirectory()).getDirectoryHandle('teamcraft-sql');
      for await (const _ of pools.keys()) return true;
    } catch (error) {}
    return false;
  })()";
  let deadline = tokio::time::Instant::now() + WAIT;
  loop {
    // A page that is still loading (the app may reload itself once its service worker took over)
    // has no context to answer in: not moved yet, look again.
    let is_moved = page
      .evaluate(script)
      .await
      .ok()
      .and_then(|value| value.into_value::<bool>().ok())
      .unwrap_or(false);
    if is_moved {
      return;
    }
    assert!(
      tokio::time::Instant::now() < deadline,
      "the store never moved to SQLite"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
  }
}

/// Whether the page's IndexedDB mirror of a store holds pages (`sql_mirror`).
async fn has_page_store(page: &Page) -> bool {
  let script = "(async () => {
    const mirrors = (await indexedDB.databases()).filter((database) =>
      database.name.startsWith('teamcraft-sql-page-'));
    for (const mirror of mirrors) {
      const db = await new Promise((resolve, reject) => {
        const open = indexedDB.open(mirror.name);
        open.onerror = () => reject(open.error);
        open.onsuccess = () => resolve(open.result);
      });
      const count = await new Promise((resolve, reject) => {
        const request = db.transaction('blocks').objectStore('blocks').count();
        request.onerror = () => reject(request.error);
        request.onsuccess = () => resolve(request.result);
      });
      db.close();
      if (count > 0) return true;
    }
    return false;
  })()";
  page.evaluate(script).await.unwrap().into_value().unwrap()
}

/// Ends every service worker: the next message starts a fresh one, which has no code loaded.
async fn stop_service_workers(page: &Page) {
  page.execute(EnableParams::default()).await.unwrap();
  page.execute(StopAllWorkersParams::default()).await.unwrap();
}

fn copy_dir(from: &Path, to: &PathBuf) {
  std::fs::create_dir_all(to).unwrap();
  for entry in std::fs::read_dir(from).unwrap() {
    let entry = entry.unwrap();
    let target = to.join(entry.file_name());
    if entry.file_type().unwrap().is_dir() {
      copy_dir(&entry.path(), &target);
    } else {
      std::fs::copy(entry.path(), target).unwrap();
    }
  }
}
