//! A phone's video plays in the Linux desktop app, in its message row and in the lightbox.
//! WebKitGTK plays such a file from a `blob:` URL only to its first frame, without an error
//! (`media/phone_video.py` writes one with a phone's layout), so the app plays videos there from
//! its loopback stream (`apps/desktop/src/core/media_stream.rs`). Before, the row stopped at the
//! first frame.
//!
//! Needs the desktop app like `desktop_perf.rs` (tests/e2e/README.md, "Desktop"), and ffmpeg with
//! libx264 to make the video; without it the test skips.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use teamcraft_core::client::OutgoingFile;
use teamcraft_e2e::desktop::{DesktopApp, DesktopSession};
use teamcraft_e2e::scenario::space_with;
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::UserId;

use crate::desktop_perf::sign_in_and_unlock;

/// How far into the three-second video the clock must get: a stuck one stays at 0.01 s.
const PLAYED_SECONDS: f64 = 2.0;
/// From the click until the video played that far.
const PLAY_WAIT: Duration = Duration::from_secs(30);
/// Where a player of `scope` stands: its source, its clock, and whether the app gave up on it.
const PLAYER_SCRIPT: &str = "(scope => {
  const video = document.querySelector(scope + ' video');
  return {
    src: video ? video.currentSrc || video.src : null,
    time: video ? video.currentTime : null,
    ended: video ? video.ended : null,
    ready: video ? video.readyState : null,
    paused: video ? video.paused : null,
    buffered: video ? [...Array(video.buffered.length).keys()].map(i => [video.buffered.start(i), video.buffered.end(i)]) : null,
    error: video && video.error ? video.error.code : null,
    unplayable: !!document.querySelector('.lightbox-unplayable'),
  };
})";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_video_plays_in_its_row_and_in_the_lightbox() {
  let Some(video) = phone_video() else {
    return;
  };
  // WebKitGTK stalls this video without an audio output, from any source: a sound server it is.
  let Some(session) = DesktopSession::start_with_sound("video").await else {
    return;
  };
  let Some(stack) = Stack::builder().start().await else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  drop(Peer::enroll(&stack, "carol").await);
  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;

  // Made once Carol's desktop device is known, so the channel's keys include it.
  let carol_tokens = stack.tokens("carol");
  let carol: UserId = stack.get(&carol_tokens, "/me").await.id().parse().unwrap();
  let space = space_with(&stack, &alice, "Videos", &[]).await;
  stack
    .add_space_member(&alice.tokens, &space.to_string(), &carol.to_string(), "member")
    .await;
  let channel = alice.client.create_channel(space, "clips").await.unwrap();
  alice.client.add_member(channel, carol).await.unwrap();
  alice
    .client
    .send_file(
      channel,
      None,
      OutgoingFile {
        file_name: "clip.mp4".into(),
        media_type: "video/mp4".into(),
        content: video,
      },
    )
    .await
    .unwrap();
  open_video_tile(&mut app, &mut alice).await;

  // A single small video plays in its row.
  click(&mut app, ".media-tile .media-open").await;
  let row = wait_until_played(&mut app, ".media-video").await;
  assert!(
    row["src"]
      .as_str()
      .is_some_and(|src| src.starts_with("http://127.0.0.1:")),
    "the row doesn't play from the stream: {row}"
  );

  // "Open larger": the lightbox plays it too.
  click(&mut app, ".media-tile .media-toolbar button").await;
  click(&mut app, ".lightbox-video .video-big-play").await;
  let lightbox = wait_until_played(&mut app, ".lightbox-video").await;
  assert!(
    lightbox["src"]
      .as_str()
      .is_some_and(|src| src.starts_with("http://127.0.0.1:")),
    "the lightbox doesn't play from the stream: {lightbox}"
  );
  app.quit().await.unwrap();
}

/// The phone's video, or `None` (the test skips) without ffmpeg and libx264.
fn phone_video() -> Option<Vec<u8>> {
  let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("media/phone_video.py");
  let out = std::env::temp_dir().join(format!("teamcraft-e2e-phone-video-{}.mp4", std::process::id()));
  let status = std::process::Command::new("python3")
    .arg(&script)
    .arg(&out)
    .status();
  match status {
    Ok(status) if status.success() => {
      let video = std::fs::read(&out).unwrap();
      drop(std::fs::remove_file(&out));
      Some(video)
    },
    _ => {
      let reason = "the video test needs python3 and ffmpeg with libx264";
      assert!(std::env::var_os("E2E_DESKTOP_REQUIRED").is_none(), "{reason}");
      eprintln!("skipping: {reason}");
      None
    },
  }
}

/// Opens the channel with the video and waits for its tile.
async fn open_video_tile(app: &mut DesktopApp, alice: &mut Peer) {
  let script = r#"(() => {
    const button = [...document.querySelectorAll('.space-btn')]
      .find(b => (b.getAttribute('aria-label') || '').startsWith("Videos"));
    button?.click();
    const entry = [...document.querySelectorAll('.sidebar .sb-item')]
      .find(e => (e.querySelector('.sb-name')?.innerText ?? '').trim() === "clips");
    entry?.click();
    return !!document.querySelector('.message-list .media-tile .media-open');
  })()"#;
  let deadline = Instant::now() + Duration::from_secs(120);
  while app.evaluate(script).await.unwrap() != json!(true) {
    alice.pump().await;
    assert!(
      Instant::now() < deadline,
      "the video's tile did not show: {:?}",
      app.text().await
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
  }
}

/// Clicks the first element `selector` names, once it is there.
async fn click(app: &mut DesktopApp, selector: &str) {
  let script = format!(
    "(() => {{ const target = document.querySelector({}); target?.click(); return !!target; }})()",
    json!(selector)
  );
  let deadline = Instant::now() + Duration::from_secs(30);
  while app.evaluate(&script).await.unwrap() != json!(true) {
    assert!(
      Instant::now() < deadline,
      "nothing to click at {selector}: {:?}",
      app.text().await
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// The player in `scope` once its clock passed [`PLAYED_SECONDS`]; fails when the app gave up on
/// the video or it didn't get that far in [`PLAY_WAIT`].
async fn wait_until_played(app: &mut DesktopApp, scope: &str) -> Value {
  let script = format!("{PLAYER_SCRIPT}({})", json!(scope));
  let deadline = Instant::now() + PLAY_WAIT;
  loop {
    let player = app.evaluate(&script).await.unwrap();
    assert_eq!(
      player["unplayable"],
      json!(false),
      "the app says it can't play the video: {player}"
    );
    if player["time"].as_f64().is_some_and(|time| time >= PLAYED_SECONDS) || player["ended"] == json!(true) {
      return player;
    }
    assert!(
      Instant::now() < deadline,
      "the video in {scope} didn't play: {player}\nlog:\n{}",
      app.log()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}
