//! Photos dropped on the Linux desktop app from a file manager (issue #2526): 22 camera JPEGs
//! dragged onto a channel attach within about a second without freezing the window, keep the
//! composer's text empty, and go out as one album with thumbnails at the speed of the link.
//!
//! The drag is a real XDND drag (tests/e2e/drag/drag_files.py: a GTK drag source moved with XTest)
//! on the app's X display, so the drop takes the path WebKitGTK gives it on Linux: the page gets no
//! files, the shell reads the dropped paths (#651). Needs the desktop app like `desktop_perf.rs`
//! (README.md, "Desktop") on an X display with XTest (`Xvnc`), and `python3` with GTK 3 (`gi`),
//! `python-xlib` and Pillow; without them the test skips.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use teamcraft_core::client::files::attachments_of;
use teamcraft_core::store::{LocalStore, MessageContent, MessageFilter};
use teamcraft_e2e::desktop::{DesktopApp, DesktopSession};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::{ConversationId, UserId};

use crate::desktop_perf::sign_in_and_unlock;

/// As many photos as the report's drop (#2526).
const PHOTOS: usize = 22;
/// The window's title, to find it on the display.
pub(crate) const WINDOW_NAME: &str = "TeamCraft";
/// From the drop until every photo is a chip in the composer.
const ATTACH_BUDGET: Duration = Duration::from_secs(2);
/// How long the chips may take to show their pictures.
const THUMBS_WAIT: Duration = Duration::from_secs(30);
/// The longest the page may go without a frame while the drop is attached.
const LONGEST_FRAME_GAP_MS: f64 = 500.0;
/// How long the page draws without a long frame before the drag starts: the app loads parts of
/// itself for seconds after it opens (the update banner's module stalled two-core runners for up to
/// two seconds, before and after #2659), and those frames are not the drop's.
const QUIET_BEFORE_DRAG: Duration = Duration::from_secs(3);
/// The narrowest the sender's album may be: Settings' standard image size is 240 px.
const MIN_ALBUM_WIDTH_PX: u64 = 200;
/// From the send until the album is on the server, read by the other side.
const SEND_BUDGET: Duration = Duration::from_secs(60);
/// Watches the page's frames and its drop events. `window.__dropWatch` keeps the numbers.
const WATCH_SCRIPT: &str = "(() => {
  const watch = window.__dropWatch = { maxGap: 0, long: [], dropAt: null, lastOverAt: null, since: performance.now() };
  addEventListener('drop', () => { watch.dropAt = performance.now(); }, true);
  addEventListener('dragover', () => { watch.lastOverAt = performance.now(); }, true);
  let last = performance.now();
  const tick = now => {
    const gap = now - last;
    if (gap > watch.maxGap) watch.maxGap = gap;
    if (gap > 100) watch.long.push([Math.round(last), Math.round(gap)]);
    last = now;
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  return true;
})()";
/// The composer's state: chips, chips with a picture, its text, and where its editor is.
pub(crate) const COMPOSER_SCRIPT: &str = "(() => {
  const composer = document.querySelector('.composer');
  const editor = composer?.querySelector('.composer-editor');
  const rect = editor?.getBoundingClientRect();
  return {
    chips: composer ? composer.querySelectorAll('.attachment-chips .chip').length : 0,
    thumbs: composer ? composer.querySelectorAll('.attachment-chips .chip-thumb').length : 0,
    text: editor ? editor.innerText.trim() : null,
    x: rect ? Math.round(rect.left + rect.width / 2) : null,
    y: rect ? Math.round(rect.top + rect.height / 2) : null,
    now: performance.now(),
  };
})()";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_photos_go_out_as_an_album_without_a_freeze() {
  let Some(helper) = drag_helper() else {
    return;
  };
  let Some(session) = DesktopSession::start("drop").await else {
    return;
  };
  let Some(stack) = Stack::builder().start().await else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  drop(Peer::enroll(&stack, "carol").await);
  let photos = make_photos(&helper, &session_dir("drop-photos"));
  let total_bytes: u64 = photos
    .iter()
    .map(|path| std::fs::metadata(path).unwrap().len())
    .sum();

  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;
  // Made once Carol's desktop device is known, so the channel's keys include it.
  let channel = shared_channel(&stack, &mut alice).await;
  open_channel(&mut app, &mut alice, "Photos", "trip").await;
  assert_eq!(app.evaluate(WATCH_SCRIPT).await.unwrap(), json!(true));

  let composer = app.evaluate(COMPOSER_SCRIPT).await.unwrap();
  let (x, y) = (composer["x"].as_i64().unwrap(), composer["y"].as_i64().unwrap());
  let dragged = Instant::now();
  let mut drag = drag_onto(&mut app, &helper, x, y, &photos).await;
  let attached = wait_for_chips(&mut app, PHOTOS).await;
  let watch = app.evaluate("window.__dropWatch").await.unwrap();
  let dropped_at = watch["dropAt"]
    .as_f64()
    .or_else(|| watch["lastOverAt"].as_f64())
    .expect("the page saw no drag");
  let attach_ms = attached["now"].as_f64().unwrap() - dropped_at;
  let thumbs = wait_for_thumbs(&mut app, PHOTOS).await;
  let thumb_count = thumbs["thumbs"].as_u64().unwrap_or_default();
  let thumbs_ms = thumbs["now"].as_f64().unwrap() - dropped_at;
  let watch = app.evaluate("window.__dropWatch").await.unwrap();
  let max_gap_ms = watch["maxGap"].as_f64().unwrap_or_default();
  eprintln!(
    "drop of {PHOTOS} photos ({total_bytes} bytes): chips after {attach_ms:.0} ms, pictures after \
     {thumbs_ms:.0} ms ({thumb_count} of them), longest frame gap {max_gap_ms:.0} ms (long frames {}), drag took {:?}",
    watch["long"],
    dragged.elapsed()
  );
  drop(drag.wait());

  // Frames are watched afresh for the send.
  app
    .evaluate("(() => { window.__dropWatch.maxGap = 0; window.__dropWatch.long = []; return true; })()")
    .await
    .unwrap();
  let sent = Instant::now();
  click_send(&mut app).await;
  let (body, files) = wait_for_album(&mut alice, channel, PHOTOS).await;
  let send_time = sent.elapsed();
  let mib_per_second = total_bytes as f64 / 1024.0 / 1024.0 / send_time.as_secs_f64();
  let row = wait_for_row(&mut app).await;
  let send_watch = app.evaluate("window.__dropWatch").await.unwrap();
  let send_gap_ms = send_watch["maxGap"].as_f64().unwrap_or_default();
  eprintln!(
    "sent in {send_time:?} ({mib_per_second:.1} MiB/s), longest frame gap {send_gap_ms:.0} ms (long \
     frames {}); body {body:?}; types {:?}; the row: {row}",
    send_watch["long"],
    files
      .iter()
      .map(|(media_type, has_thumbnail)| format!(
        "{media_type}{}",
        if *has_thumbnail { "+thumb" } else { "" }
      ))
      .collect::<Vec<_>>()
  );

  assert!(
    composer_text_was_empty(&attached),
    "the file names went into the composer: {attached}"
  );
  assert_eq!(thumb_count, PHOTOS as u64, "chips without their picture");
  assert!(body.trim().is_empty(), "the message carries text: {body:?}");
  // The message carries the thumbnails of its first pictures, as many as fit its budget: at least
  // the album's four tiles.
  assert!(
    files.iter().all(|(media_type, _)| media_type == "image/jpeg")
      && files[..4].iter().all(|(_, has_thumbnail)| *has_thumbnail),
    "not an album of pictures with thumbnails: {files:?}"
  );
  assert!(
    attach_ms <= ATTACH_BUDGET.as_millis() as f64,
    "the chips took {attach_ms:.0} ms"
  );
  assert!(
    max_gap_ms <= LONGEST_FRAME_GAP_MS && send_gap_ms <= LONGEST_FRAME_GAP_MS,
    "the window froze for {max_gap_ms:.0} ms on the drop, {send_gap_ms:.0} ms on the send"
  );
  assert!(send_time <= SEND_BUDGET, "sending took {send_time:?}");
  assert_eq!(row["albums"], json!(1), "the sender sees no album: {row}");
  // An album keeps its width in every density: in the default one it once collapsed to its 4 px
  // gap, and its upload pill with it (#2659).
  assert!(
    row["albumWidth"].as_u64().unwrap_or_default() >= MIN_ALBUM_WIDTH_PX,
    "the album is too narrow to see: {row}"
  );
  assert!(
    !row["text"].as_str().unwrap_or_default().contains("PXL_"),
    "the row shows the file names as text: {row}"
  );

  // The app closes while the next album goes up: after a restart it still arrives, once. (Closed
  // before the page handed the files to the core, in the seconds the copies take, the message is
  // lost: docs/robustness-audit.md, "Send while files are handed over".)
  let mut drag = drag_onto(&mut app, &helper, x, y, &photos).await;
  wait_for_thumbs(&mut app, PHOTOS).await;
  drop(drag.wait());
  click_send(&mut app).await;
  wait_until(
    &mut app,
    "the second album going up",
    "(() => { const pills = [...document.querySelectorAll('.message-list .upload-pill')]; \
     const text = (pills.at(-1)?.querySelector('.upload-pill-text')?.innerText ?? '').trim(); return /^\\d/.test(text) && !text.startsWith('0 B'); })()",
  )
  .await;
  app.quit().await.unwrap();
  let restarted = Instant::now();
  let app = session.launch(&stack.base_url).await.unwrap();
  let deadline = Instant::now() + Duration::from_secs(300);
  while albums_at(&alice, channel, PHOTOS) < 2 {
    alice.pump_reconnecting().await;
    assert!(
      Instant::now() < deadline,
      "the album sent before the restart never arrived"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  eprintln!(
    "the album sent while the app closed arrived {:?} after the restart",
    restarted.elapsed()
  );
  settle_for(&mut alice, Duration::from_secs(5)).await;
  assert_eq!(albums_at(&alice, channel, PHOTOS), 2, "an album arrived twice");
  app.quit().await.unwrap();
}

pub(crate) async fn click_send(app: &mut DesktopApp) {
  let script =
    "(() => { const b = document.querySelector('.composer .send-btn'); b?.click(); return !!b; })()";
  assert_eq!(app.evaluate(script).await.unwrap(), json!(true));
}

/// Waits until `script` is true in the page.
async fn wait_until(app: &mut DesktopApp, what: &str, script: &str) {
  let deadline = Instant::now() + Duration::from_secs(60);
  while app.evaluate(script).await.unwrap() != json!(true) {
    assert!(Instant::now() < deadline, "no {what}: {:?}", app.text().await);
    tokio::time::sleep(Duration::from_millis(50)).await;
  }
}

/// Alice's messages in `channel` with at least `count` files.
fn albums_at(alice: &Peer, channel: ConversationId, count: usize) -> usize {
  alice
    .store
    .messages(channel, MessageFilter::TopLevel)
    .unwrap()
    .iter()
    .filter(|message| attachments_of(&message.content).len() >= count)
    .count()
}

/// Keeps Alice's gateway going for `duration`, so anything late arrives.
async fn settle_for(alice: &mut Peer, duration: Duration) {
  let until = Instant::now() + duration;
  while Instant::now() < until {
    alice.pump_reconnecting().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// The drag helper, when `python3` has what it needs; `None` skips the test (or fails it with
/// `E2E_DESKTOP_REQUIRED`).
pub(crate) fn drag_helper() -> Option<PathBuf> {
  let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("drag/drag_files.py");
  let probe = std::process::Command::new("python3")
    .args([
      "-c",
      "import gi, Xlib.ext.xtest, PIL; gi.require_version('Gtk', '3.0')",
    ])
    .status();
  if probe.is_ok_and(|status| status.success()) && std::env::var_os("DISPLAY").is_some() {
    return Some(helper);
  }
  let reason = "the drop test needs DISPLAY and python3 with gi (GTK 3), python-xlib and Pillow";
  assert!(std::env::var_os("E2E_DESKTOP_REQUIRED").is_none(), "{reason}");
  eprintln!("skipping: {reason}");
  None
}

fn session_dir(name: &str) -> PathBuf {
  let directory = std::env::temp_dir().join(format!("teamcraft-e2e-{name}-{}", std::process::id()));
  drop(std::fs::remove_dir_all(&directory));
  directory
}

fn make_photos(helper: &Path, directory: &Path) -> Vec<PathBuf> {
  let status = std::process::Command::new("python3")
    .arg(helper)
    .arg("photos")
    .arg(directory)
    .arg(PHOTOS.to_string())
    .status()
    .unwrap();
  assert!(status.success(), "the photos were not made");
  let mut photos: Vec<PathBuf> = std::fs::read_dir(directory)
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .collect();
  photos.sort();
  photos
}

/// Starts the drag of `files` to (`x`, `y`) once the helper is up and the page has drawn
/// [`QUIET_BEFORE_DRAG`] without a long frame; the page's frames are watched afresh from then on.
async fn drag_onto(
  app: &mut DesktopApp,
  helper: &Path,
  x: i64,
  y: i64,
  files: &[PathBuf],
) -> std::process::Child {
  let mut child = std::process::Command::new("python3")
    .arg(helper)
    .args(["drag", WINDOW_NAME, &x.to_string(), &y.to_string()])
    .args(files)
    .env("GDK_BACKEND", "x11")
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .spawn()
    .unwrap();
  let stdout = child.stdout.take().unwrap();
  let ready = tokio::task::spawn_blocking(move || {
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line).unwrap();
    line
  })
  .await
  .unwrap();
  assert_eq!(ready.trim(), "ready", "the drag helper did not start");
  wait_for_quiet_frames(app).await;
  std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"go\n").unwrap();
  child
}

/// Waits until the page drew [`QUIET_BEFORE_DRAG`] without a long frame (at most 30 s), then
/// watches its frames afresh.
async fn wait_for_quiet_frames(app: &mut DesktopApp) {
  let script = "(() => { const watch = window.__dropWatch; const last = watch.long.at(-1); \
     return performance.now() - Math.max(watch.since, last ? last[0] + last[1] : 0); })()";
  let deadline = Instant::now() + Duration::from_secs(30);
  while Instant::now() < deadline {
    let quiet_ms = app.evaluate(script).await.unwrap().as_f64().unwrap_or_default();
    if quiet_ms >= QUIET_BEFORE_DRAG.as_millis() as f64 {
      break;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  let reset = "(() => { const watch = window.__dropWatch; watch.maxGap = 0; watch.long = []; \
     watch.dropAt = null; watch.lastOverAt = null; return true; })()";
  assert_eq!(app.evaluate(reset).await.unwrap(), json!(true));
}

/// Alice's space "Photos" with a channel "trip" Carol is in.
pub(crate) async fn shared_channel(stack: &Stack, alice: &mut Peer) -> ConversationId {
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(stack, alice, "Photos", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;
  let channel = alice.client.create_channel(space, "trip").await.unwrap();
  alice.client.add_member(channel, carol).await.unwrap();
  alice.client.send_text(channel, None, "the trip").await.unwrap();
  channel
}

pub(crate) async fn open_channel(app: &mut DesktopApp, alice: &mut Peer, space: &str, channel: &str) {
  let script = format!(
    r#"(() => {{
      const button = [...document.querySelectorAll('.space-btn')]
        .find(b => (b.getAttribute('aria-label') || '').startsWith({space:?}));
      button?.click();
      const entry = [...document.querySelectorAll('.sidebar .sb-item')]
        .find(e => (e.querySelector('.sb-name')?.innerText ?? '').trim() === {channel:?});
      entry?.click();
      return !!document.querySelector('.composer .composer-editor')
        && (document.querySelector('.message-list')?.innerText ?? '').includes('the trip');
    }})()"#
  );
  let deadline = Instant::now() + Duration::from_secs(120);
  while app.evaluate(&script).await.unwrap() != json!(true) {
    alice.pump().await;
    assert!(
      Instant::now() < deadline,
      "the channel did not open: {:?}",
      app.text().await
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

pub(crate) async fn wait_for_chips(app: &mut DesktopApp, count: usize) -> Value {
  wait_for_composer(
    app,
    |state| state["chips"].as_u64() == Some(count as u64),
    "chips",
  )
  .await
}

/// The composer once every chip shows its picture, or after [`THUMBS_WAIT`] as it is then.
async fn wait_for_thumbs(app: &mut DesktopApp, count: usize) -> Value {
  let deadline = Instant::now() + THUMBS_WAIT;
  loop {
    let state = app.evaluate(COMPOSER_SCRIPT).await.unwrap();
    if state["thumbs"].as_u64() == Some(count as u64) || Instant::now() > deadline {
      return state;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

async fn wait_for_composer(app: &mut DesktopApp, done: impl Fn(&Value) -> bool, what: &str) -> Value {
  let deadline = Instant::now() + Duration::from_secs(180);
  loop {
    let state = app.evaluate(COMPOSER_SCRIPT).await.unwrap();
    if done(&state) {
      return state;
    }
    assert!(
      Instant::now() < deadline,
      "the composer shows no {what}: {state}\nlog:\n{}",
      app.log()
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
  }
}

/// The sender's rows once the album shows (or after 30 s): how many albums, and the rows' text.
async fn wait_for_row(app: &mut DesktopApp) -> Value {
  let script = "(() => ({
    albums: document.querySelectorAll('.message-list .media-grid').length,
    albumWidth: Math.round(document.querySelector('.message-list .media-grid')?.getBoundingClientRect().width ?? 0),
    text: [...document.querySelectorAll('.message-list .msg-body')].map(body => body.innerText).join('\\n'),
  }))()";
  let deadline = Instant::now() + Duration::from_secs(30);
  loop {
    let row = app.evaluate(script).await.unwrap();
    if row["albums"].as_u64().unwrap_or_default() > 0 || Instant::now() > deadline {
      return row;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

fn composer_text_was_empty(state: &Value) -> bool {
  state["text"].as_str().is_some_and(str::is_empty)
}

/// The text and files (media type, whether it has a thumbnail) of the message with `count` files
/// once Alice has it.
async fn wait_for_album(
  alice: &mut Peer,
  channel: ConversationId,
  count: usize,
) -> (String, Vec<(String, bool)>) {
  let deadline = Instant::now() + Duration::from_secs(300);
  loop {
    alice.pump_reconnecting().await;
    let messages = alice.store.messages(channel, MessageFilter::TopLevel).unwrap();
    for message in messages.iter().rev() {
      let files = attachments_of(&message.content);
      if files.len() >= count {
        let body = match &message.content {
          MessageContent::Text { body, .. } => body.clone(),
          _ => String::new(),
        };
        let files = files
          .iter()
          .map(|file| (file.media_type.clone(), file.maybe_thumbnail.is_some()))
          .collect();
        return (body, files);
      }
    }
    assert!(Instant::now() < deadline, "the album never arrived");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}
