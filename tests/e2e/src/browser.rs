//! Headless Chromium over the DevTools protocol (chromiumoxide): no driver binary and no Node.
//! Failing tests leave a screenshot in `target/e2e-artifacts/`.

use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::PathBuf;

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::page::{Page, ScreenshotParams};
use futures_util::{FutureExt, StreamExt};

/// How long a command to the browser (a page script, a click) may take. A script that waits for
/// something that never comes fails the test after this, not after the job's timeout.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Starts the browser with a stderr that stays open; the script says why.
const CHROME_LAUNCHER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/chrome.sh");
/// What the browser wrote to its stderr, in its profile: gone with it when the test closes the
/// browser, there to read after a failure.
const CHROME_STDERR_FILE: &str = "stderr.log";

/// A browser process with one page; closed on drop of the handler task.
pub struct BrowserSession {
  browser: Browser,
  pub page: Page,
  handler: tokio::task::JoinHandle<()>,
  profile: PathBuf,
}

/// Whether chromiumoxide emulates its default viewport (800x600, no touch) on every page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewportEmulation {
  Default,
  Off,
}

impl BrowserSession {
  /// Launches headless Chromium. `None` (with a skip message) when no browser is installed, unless
  /// `E2E_REQUIRED=1` demands one.
  pub async fn launch() -> Option<Self> {
    Self::launch_with(&[]).await
  }

  /// [`Self::launch`] with more command line switches (fake camera and microphone for calls).
  pub async fn launch_with(extra_args: &[&str]) -> Option<Self> {
    Self::launch_with_timeout(extra_args, REQUEST_TIMEOUT, ViewportEmulation::Default).await
  }

  /// [`Self::launch_with`] for pages whose pointer comes from `extra_args` (a hovering mouse by
  /// Blink settings): the default viewport emulation turns touch emulation off, which resets the
  /// page's pointer to what headless Chromium has without a device.
  pub async fn launch_with_pointer(extra_args: &[&str]) -> Option<Self> {
    Self::launch_with_timeout(extra_args, REQUEST_TIMEOUT, ViewportEmulation::Off).await
  }

  /// [`Self::launch`] for page scripts that wait for the app much longer than
  /// [`REQUEST_TIMEOUT`] (perf.rs).
  pub async fn launch_for_measurements() -> Option<Self> {
    Self::launch_with_timeout(
      &[],
      std::time::Duration::from_secs(300),
      ViewportEmulation::Default,
    )
    .await
  }

  async fn launch_with_timeout(
    extra_args: &[&str],
    request_timeout: std::time::Duration,
    viewport: ViewportEmulation,
  ) -> Option<Self> {
    let is_required = std::env::var("E2E_REQUIRED").is_ok_and(|value| value == "1");
    let Some(executable) = find_chrome() else {
      assert!(
        !is_required,
        "no Chrome or Chromium found (set CHROME=/path/to/chrome)"
      );
      eprintln!("skipping: no Chrome or Chromium found (set CHROME=/path/to/chrome)");
      return None;
    };
    // A fresh profile per launch: the default one is shared and would keep Keycloak's session cookie.
    let profile = std::env::temp_dir().join(format!("teamcraft-e2e-chrome-{:016x}", random_u64()));
    std::fs::create_dir_all(&profile).expect("creating the browser's profile");
    let mut builder = BrowserConfig::builder();
    if viewport == ViewportEmulation::Off {
      builder = builder.viewport(None);
    }
    // chromiumoxide adds the leading `--` itself.
    for arg in extra_args {
      builder = builder.arg(arg.trim_start_matches('-'));
    }
    let config = builder
      .chrome_executable(CHROME_LAUNCHER)
      .env("E2E_CHROME", executable.to_string_lossy())
      .env(
        "E2E_CHROME_STDERR",
        profile.join(CHROME_STDERR_FILE).to_string_lossy(),
      )
      .user_data_dir(profile.clone())
      // CI containers run as root without user namespaces.
      .no_sandbox()
      // The UI follows the browser language; the tests look for English texts.
      .arg("lang=en-US")
      .arg("accept-lang=en-US")
      .window_size(1360, 840)
      .request_timeout(request_timeout)
      .build()
      .expect("browser config");
    let (browser, mut handler) = Browser::launch(config).await.expect("launching the browser");
    let handler = tokio::spawn(async move { while handler.next().await.is_some() {} });
    let page = browser.new_page("about:blank").await.expect("opening a page");
    let_workers_start(&page).await;
    throttle_cpu(&page).await;
    Some(Self {
      browser,
      page,
      handler,
      profile,
    })
  }

  /// Runs `scenario`; if it panics, saves a screenshot named after `test_name`, then re-panics.
  pub async fn screenshot_on_failure<F, Fut>(&self, test_name: &str, scenario: F)
  where
    F: FnOnce(Page) -> Fut,
    Fut: Future<Output = ()>,
  {
    let outcome = AssertUnwindSafe(scenario(self.page.clone())).catch_unwind().await;
    if let Err(panic) = outcome {
      let path = artifact_dir().join(format!("{test_name}.png"));
      let _ = std::fs::create_dir_all(artifact_dir());
      match self
        .page
        .save_screenshot(ScreenshotParams::builder().full_page(true).build(), &path)
        .await
      {
        Ok(_) => eprintln!("screenshot of the failure: {}", path.display()),
        Err(error) => eprintln!("could not take a screenshot: {error}"),
      }
      let url = self.page.url().await.ok().flatten().unwrap_or_default();
      eprintln!("page at the failure: {url}");
      resume_unwind(panic);
    }
  }

  /// Opens another tab of the same browser (same profile and origin storage) at `url`.
  pub async fn new_page(&self, url: &str) -> Page {
    let page = self.browser.new_page(url).await.expect("opening a page");
    let_workers_start(&page).await;
    throttle_cpu(&page).await;
    prefer_mouse(&page).await;
    page
  }

  /// The browser's own profile directory: every process of this browser has it on its command line
  /// (see [`crate::resources::ProcessUsage::of_matching`]).
  pub fn profile_dir(&self) -> &std::path::Path {
    &self.profile
  }

  pub async fn close(mut self) {
    let _ = self.browser.close().await;
    let _ = self.browser.wait().await;
    self.handler.abort();
    let _ = std::fs::remove_dir_all(&self.profile);
  }
}

/// What a page wrote to its console, kept for the report of a failing test: printed when the test
/// panics (the guard is dropped while unwinding), dropped silently otherwise. The tab hand-over
/// tests (#2649) race between two pages, and what each tab logged is the only trace of the order.
pub struct ConsoleReport {
  label: String,
  lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl ConsoleReport {
  /// Starts collecting the console of `page`, named `label` in the report.
  pub async fn attach(page: &Page, label: &str) -> Self {
    use chromiumoxide::cdp::js_protocol::runtime::{EventConsoleApiCalled, EventExceptionThrown};

    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mut calls = page
      .event_listener::<EventConsoleApiCalled>()
      .await
      .expect("listening to the console");
    let mut exceptions = page
      .event_listener::<EventExceptionThrown>()
      .await
      .expect("listening to page errors");
    let sink = lines.clone();
    tokio::spawn(async move {
      while let Some(event) = calls.next().await {
        let text: Vec<String> = event
          .args
          .iter()
          .map(|arg| {
            arg.value.as_ref().map_or_else(
              || arg.description.clone().unwrap_or_default(),
              |value| value.to_string(),
            )
          })
          .collect();
        sink.lock().unwrap().push(format!(
          "{:.0} {:?}: {}",
          *event.timestamp.inner(),
          event.r#type,
          text.join(" ")
        ));
      }
    });
    let sink = lines.clone();
    tokio::spawn(async move {
      while let Some(event) = exceptions.next().await {
        sink.lock().unwrap().push(format!(
          "{:.0} exception: {}",
          *event.timestamp.inner(),
          event.exception_details.text
        ));
      }
    });
    Self {
      label: label.to_owned(),
      lines,
    }
  }
}

impl Drop for ConsoleReport {
  fn drop(&mut self) {
    if !std::thread::panicking() {
      return;
    }
    for line in self.lines.lock().unwrap().iter() {
      eprintln!("console of {}: {line}", self.label);
    }
  }
}

/// The ports browser tests serve the web client on, one lane each: tests on different ports run at
/// the same time. Each is a redirect target of the dev realm's apps client ([`lease_web_port`]
/// registers them on the running Keycloak). A test that measures alone leases all of them.
pub const WEB_TEST_PORTS: [u16; 8] = [8082, 8083, 8084, 8085, 8086, 8087, 8089, 8090];

/// Exclusive use of a web client port for as long as it is held, across every test process on the
/// machine: other checkouts run the suite too, and a second server on the port fails to start.
pub struct WebPortLease {
  _file: std::fs::File,
}

/// Waits until no other test (in this process or another) uses `port`. Signing in on the port's
/// origin needs it registered at the identity provider: every test port is, on the dev realm.
pub async fn lease_web_port(port: u16) -> WebPortLease {
  debug_assert!(WEB_TEST_PORTS.contains(&port), "{port} is not a web test port");
  // A missing dev stack makes the test skip (or fail) at its start, with a better message.
  if let Err(error) = crate::keycloak::ensure_web_ports(&WEB_TEST_PORTS).await {
    eprintln!("could not register the web test ports at Keycloak: {error}");
  }
  let path = std::env::temp_dir().join(format!("teamcraft-e2e-web-port-{port}.lock"));
  let file = std::fs::File::options()
    .create(true)
    .truncate(false)
    .write(true)
    .open(&path)
    .expect("opening the port lock file");
  // An advisory lock, released when the file is closed (also when the test process dies). It
  // belongs to this open file, so it also keeps out other tests of this process.
  let file = tokio::task::spawn_blocking(move || {
    file.lock().expect("locking the port lock file");
    file
  })
  .await
  .expect("waiting for the port lock");
  WebPortLease { _file: file }
}

/// Every web test port, for a test that must run alone (measurements). Taken in ascending order, so
/// two tests that take several never wait on each other.
pub async fn lease_every_web_port() -> Vec<WebPortLease> {
  let mut leases = Vec::with_capacity(WEB_TEST_PORTS.len());
  for port in WEB_TEST_PORTS {
    leases.push(lease_web_port(port).await);
  }
  leases
}

/// `$E2E_ARTIFACTS`, else `target/e2e-artifacts` of the workspace.
pub fn artifact_dir() -> PathBuf {
  std::env::var_os("E2E_ARTIFACTS")
    .map(PathBuf::from)
    .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/e2e-artifacts"))
}

/// The web client built by `tests/e2e/web/build.sh` (or `$E2E_WEB_DIR`).
pub fn web_dir() -> Option<PathBuf> {
  let dir = std::env::var_os("E2E_WEB_DIR")
    .map(PathBuf::from)
    .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/e2e-web"));
  dir
    .join("index.html")
    .exists()
    .then(|| dir.canonicalize().unwrap_or(dir))
}

fn random_u64() -> u64 {
  use rand_core::RngCore;
  rand_core::OsRng.next_u64()
}

fn find_chrome() -> Option<PathBuf> {
  if let Some(path) = std::env::var_os("CHROME") {
    return Some(PathBuf::from(path));
  }
  let path = std::env::var_os("PATH")?;
  [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "chrome",
  ]
  .iter()
  .find_map(|name| {
    std::env::split_paths(&path)
      .map(|dir| dir.join(name))
      .find(|candidate| candidate.is_file())
  })
}

/// chromiumoxide attaches to every target a page starts and pauses it until it is told to run
/// (`waitForDebuggerOnStart`); the page's service worker then stays in "starting" for good, and
/// `navigator.serviceWorker.ready` never settles (#460). The page's own auto-attach is set again
/// without the pause.
async fn let_workers_start(page: &Page) {
  use chromiumoxide::cdp::browser_protocol::target::SetAutoAttachParams;
  let params = SetAutoAttachParams::builder()
    .auto_attach(true)
    .wait_for_debugger_on_start(false)
    .flatten(true)
    .build()
    .expect("auto-attach parameters");
  page
    .execute(params)
    .await
    .expect("letting the page's workers start");
}

/// `E2E_CPU_THROTTLE=<rate>` (e.g. 4) slows every page's main thread down by that factor, as a
/// loaded CI runner does: races between tabs show up in a few runs instead of a few nights.
async fn throttle_cpu(page: &Page) {
  use chromiumoxide::cdp::browser_protocol::emulation::SetCpuThrottlingRateParams;
  let Some(rate) = std::env::var("E2E_CPU_THROTTLE")
    .ok()
    .and_then(|value| value.parse::<f64>().ok())
    .filter(|rate| *rate > 1.0)
  else {
    return;
  };
  page
    .execute(SetCpuThrottlingRateParams::new(rate))
    .await
    .expect("throttling the page's CPU");
}

/// A headless browser has no mouse and, on a machine with a touch screen, reports a coarse primary
/// pointer: Enter would then insert a newline instead of sending (issue #444). Turns touch off.
pub async fn prefer_mouse(page: &Page) {
  use chromiumoxide::cdp::browser_protocol::emulation::SetTouchEmulationEnabledParams;
  page
    .execute(SetTouchEmulationEnabledParams::new(false))
    .await
    .expect("turning touch emulation off");
}
