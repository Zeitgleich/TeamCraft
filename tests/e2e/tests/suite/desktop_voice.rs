//! Voice messages in the Linux desktop app (#204): unplayed marks that reach the person's other
//! device, playing on by itself, and listening to a recording of the shell's before it is sent. The
//! web client's flow is in `web_voice.rs`.
//!
//! Needs the desktop app and a sound server (tests/e2e/README.md, "The desktop app").

use std::time::{Duration, Instant};

use serde_json::json;
use teamcraft_e2e::desktop::{DesktopApp, DesktopSession};
use teamcraft_e2e::{Peer, Stack};

use crate::desktop_perf::sign_in_and_unlock;
use crate::web_voice::{BETWEEN, send_voice, unplayed, voices};

const WAIT: Duration = Duration::from_secs(60);
const OLDER: &str = "a message that is already here";
const PRESS_END: &str = "document.querySelector('.voice-strip .voice-wave')\
  .dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true }))";
const PLAYING: &str = "[...document.querySelectorAll('.voice-card .audio-play')].findIndex(e => e.classList.contains('is-playing'))";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_messages_play_on_and_a_recording_is_heard_in_the_desktop_app() {
  let Some(session) = DesktopSession::start_with_sound("voice").await else {
    return;
  };
  let Some(stack) = Stack::builder().start().await else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  let mut phone = Peer::enroll(&stack, "carol").await;
  let dm = alice.client.open_dm(phone.user_id()).await.unwrap();
  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;
  // Once Alice's client took the app's new device into the conversation's encryption.
  let deadline = Instant::now() + WAIT;
  loop {
    alice.pump().await;
    phone.pump().await;
    if alice.client.send_text(dm, None, OLDER).await.is_ok() {
      break;
    }
    assert!(
      Instant::now() < deadline,
      "Alice could not write to the direct chat"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
  app.wait_for_text(OLDER, WAIT).await.unwrap();

  send_voice(&mut alice, dm).await;
  send_voice(&mut alice, dm).await;
  alice.client.send_text(dm, None, BETWEEN).await.unwrap();
  send_voice(&mut alice, dm).await;
  phone
    .wait_until("the voice messages", |peer| unplayed(peer, dm) == 3)
    .await;
  wait_for_count(&mut app, ".voice-unplayed", 3).await;

  // One press plays all three: the second follows directly, the third wasn't played yet.
  app
    .evaluate("document.querySelector('.voice-card .audio-play').click()")
    .await
    .unwrap();
  assert_eq!(cards_played(&mut app).await, [0, 1, 2]);
  wait_for_count(&mut app, ".voice-unplayed", 0).await;
  let deadline = Instant::now() + Duration::from_secs(90);
  while unplayed(&phone, dm) > 0 {
    assert!(Instant::now() < deadline, "the phone still marks them");
    phone.client.sync_account_data().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
  }

  // The shell records from ALSA's null device: silence, but a take like any other.
  app.click("Record a voice message").await.unwrap();
  app.wait_for_text("your microphone", WAIT).await.unwrap();
  app.click("Continue").await.unwrap();
  tokio::time::sleep(Duration::from_millis(2_500)).await;
  app.click("Stop recording").await.unwrap();
  app.click("Play recording").await.unwrap();
  wait_for_count(&mut app, "[aria-label='Pause recording']", 1).await;
  // The null device has no clock: a take of seconds is minutes long. The End key jumps to its end.
  app.evaluate(PRESS_END).await.unwrap();
  wait_for_count(&mut app, "[aria-label='Play recording']", 1).await;
  assert_eq!(count(&mut app, ".voice-strip .file-error").await, 0);
  app.click("Send voice message").await.unwrap();
  wait_for_count(&mut app, ".voice-card", 4).await;
  phone
    .wait_until("the sent recording", |peer| voices(peer, dm) == 4)
    .await;
  app.quit().await.unwrap();
}

/// The cards that play from now on, in order, until none has for a while.
async fn cards_played(app: &mut DesktopApp) -> Vec<i64> {
  let mut order = Vec::new();
  let mut last_seen = Instant::now();
  // The first one downloads before it plays.
  while last_seen.elapsed() < Duration::from_secs(if order.is_empty() { 30 } else { 4 }) {
    let playing = app.evaluate(PLAYING).await.unwrap();
    // WebKit's inspector reports numbers as floats.
    let playing = playing.as_f64().map_or(-1, |index| index as i64);
    if playing >= 0 {
      last_seen = Instant::now();
      if order.last() != Some(&playing) {
        order.push(playing);
      }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
  order
}

async fn count(app: &mut DesktopApp, selector: &str) -> usize {
  let script = format!("document.querySelectorAll({}).length", json!(selector));
  let found = app.evaluate(&script).await.unwrap();
  found.as_f64().map_or(0, |count| count as usize)
}

async fn wait_for_count(app: &mut DesktopApp, selector: &str, wanted: usize) {
  let deadline = Instant::now() + WAIT;
  loop {
    let found = count(app, selector).await;
    if found == wanted {
      return;
    }
    assert!(Instant::now() < deadline, "{found} of {selector}, not {wanted}");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}
