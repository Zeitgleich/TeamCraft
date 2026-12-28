//! How much of its stack the web client needs (#2917). A page whose stack runs over traps with
//! "memory access out of bounds" and stays blank, and nothing warns before: a view's type grows a
//! little with every change, and its value stands on the stack while it is built. This reads how
//! deep the stack has been, from the release bundle, at a signed-in start, in a channel and with
//! files in the composer.

use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::page::AddScriptToEvaluateOnNewDocumentParams;
use chromiumoxide::page::Page;
use teamcraft_e2e::browser::{BrowserSession, lease_web_port, web_dir};
use teamcraft_e2e::scenario::{channel_with, space_with};
use teamcraft_e2e::{Peer, Stack};

use crate::perf::sign_in_and_unlock;
use crate::web::{wait_for_element, wait_for_text};

/// The port `sign_in_and_unlock` signs in on; the lease keeps the browser tests that share it apart.
const PORT: u16 = 8090;
const WEB_ORIGIN: &str = "http://127.0.0.1:8090";
/// The linker's default, which the release build keeps (`scripts/build-app.sh`).
const STACK_BYTES: usize = 1024 * 1024;
/// Room for ordinary growth, and time to act before a page traps.
const MAX_USED_BYTES: usize = STACK_BYTES * 5 / 8;
/// Views that show after the page is quiet (the lazily loaded parts) are built in this time.
const SETTLE: Duration = Duration::from_secs(3);

/// Keeps the memory of every module the page starts.
const KEEP_MEMORIES: &str = r#"
  window.__memories = [];
  for (const name of ["instantiate", "instantiateStreaming"]) {
    const original = WebAssembly[name].bind(WebAssembly);
    WebAssembly[name] = async (...args) => {
      const result = await original(...args);
      for (const value of Object.values((result.instance || result).exports)) {
        if (value instanceof WebAssembly.Memory && !__memories.includes(value)) __memories.push(value);
      }
      return result;
    };
  }"#;

/// The stack is the lowest part of a module's memory, starts as zeros and grows down from its end:
/// what lies above the lowest byte ever written has been in use.
const USED_BYTES: &str = r#"
  Math.max(0, ...__memories.map(memory => {
    const stack = new Uint8Array(memory.buffer, 0, Math.min(STACK_BYTES, memory.buffer.byteLength));
    const lowest = stack.findIndex(byte => byte !== 0);
    return lowest < 0 ? 0 : stack.length - lowest;
  }))"#;

const PASTE_FILES: &str = r#"(() => {
  const clipboardData = new DataTransfer();
  for (const name of ["report.txt", "notes.txt", "table.csv"]) {
    clipboardData.items.add(new File(["text"], name, { type: "text/plain" }));
  }
  const composer = document.querySelector("[data-composer]");
  composer.focus();
  composer.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
})()"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_web_client_leaves_room_on_its_stack() {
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
    .start()
    .await
  else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let mut bob = Peer::enroll(&stack, "bob").await;
  let space = space_with(&stack, &alice, "Project A", &[(&bob, "member")]).await;
  let channel = channel_with(&mut alice, space, "general", &mut [&mut bob]).await;
  alice.client.send_text(channel, None, "hello").await.unwrap();

  let mut too_deep = Vec::new();
  for (screen, width, height, is_mobile) in [("desktop", 1440, 900, false), ("phone", 390, 844, true)] {
    let browser = BrowserSession::launch().await.expect("a browser");
    let page = browser.new_page("about:blank").await;
    page
      .execute(SetDeviceMetricsOverrideParams::new(width, height, 1.0, is_mobile))
      .await
      .unwrap();
    page
      .execute(AddScriptToEvaluateOnNewDocumentParams::new(KEEP_MEMORIES))
      .await
      .unwrap();
    sign_in_and_unlock(&page, WEB_ORIGIN, "alice").await;

    page.goto(format!("{WEB_ORIGIN}/?backend=server")).await.unwrap();
    wait_for_text(&page, "Activity").await;
    let start = used_bytes(&page).await;
    page.goto(format!("{WEB_ORIGIN}/c/{channel}")).await.unwrap();
    wait_for_element(&page, "[data-composer]").await;
    let in_channel = used_bytes(&page).await;
    page.evaluate(PASTE_FILES).await.unwrap();
    wait_for_element(&page, ".attachment-chips .chip").await;
    let with_files = used_bytes(&page).await;

    println!("stack on a {screen}: start {start}, channel {in_channel}, with files {with_files} bytes");
    for (place, used) in [("start", start), ("channel", in_channel), ("files", with_files)] {
      assert!(used > 0, "nothing measured on a {screen} ({place})");
      if used > MAX_USED_BYTES {
        too_deep.push(format!("{screen}, {place}: {used}"));
      }
    }
    browser.close().await;
  }
  stack.stop().await;
  assert!(
    too_deep.is_empty(),
    "more than {MAX_USED_BYTES} of the {STACK_BYTES} bytes of stack in use: {too_deep:?}. \
     Find the biggest frames and type-erase their views (`into_any`), see docs/performance.md"
  );
}

async fn used_bytes(page: &Page) -> usize {
  tokio::time::sleep(SETTLE).await;
  page
    .evaluate(USED_BYTES.replace("STACK_BYTES", &STACK_BYTES.to_string()))
    .await
    .unwrap()
    .into_value()
    .unwrap()
}
