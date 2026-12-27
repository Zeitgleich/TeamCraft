//! Attachments dragged out of the Linux desktop app into another app (#208): a file card and a photo
//! arrive as decrypted copies in the app's private cache folder, under a name that can't leave it;
//! the same drag back into the window attaches the file; and the next start deletes copies left behind.
//!
//! The drags are real (tests/e2e/drag/drag_files.py: XTest moves the pointer, a GTK window takes the
//! files as a file manager does), so WebKitGTK's own drag has to give way to the shell's. Needs what
//! `desktop_drop.rs` needs; without it the test skips.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use teamcraft_core::client::OutgoingFile;
use teamcraft_core::client::files::attachments_of;
use teamcraft_core::store::{AttachmentRef, LocalStore, MessageFilter};
use teamcraft_e2e::desktop::{DesktopApp, DesktopSession};
use teamcraft_e2e::{Peer, Stack};
use teamcraft_proto::ConversationId;

use crate::desktop_drop::{
  COMPOSER_SCRIPT, WINDOW_NAME, click_send, drag_helper, open_channel, shared_channel, wait_for_chips,
};
use crate::desktop_perf::sign_in_and_unlock;

/// A sender's name that would leave the folder if it were taken as a path.
const HOSTILE_NAME: &str = "../../agenda final.txt";
const HOSTILE_CONTENT: &[u8] = b"agenda: budget, hiring, launch";
/// The dragged card's name line: beside its buttons.
const CARD: &str = ".message-list .file-card .file-name";
const PHOTO: &str = ".message-list .media-open";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachments_are_dragged_out_and_back_in() {
  let Some(helper) = drag_helper() else {
    return;
  };
  let Some(session) = DesktopSession::start("drag-out").await else {
    return;
  };
  let Some(stack) = Stack::builder().start().await else {
    return;
  };
  let mut alice = Peer::enroll(&stack, "alice").await;
  drop(Peer::enroll(&stack, "carol").await);
  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;
  let channel = shared_channel(&stack, &mut alice).await;
  let photo = make_photo(&helper).await;
  send(&mut alice, channel, HOSTILE_NAME, "text/plain", HOSTILE_CONTENT).await;
  send(&mut alice, channel, "beach.jpg", "image/jpeg", &photo).await;
  open_channel(&mut app, &mut alice, "Photos", "trip").await;

  let card = take(&mut app, &helper, CARD).await;
  assert_eq!(std::fs::read(&card).unwrap(), HOSTILE_CONTENT);
  let copies = card.parent().and_then(Path::parent).unwrap().to_owned();
  assert!(
    copies.ends_with("dragged-files"),
    "the copy left its folder: {}",
    card.display()
  );
  for folder in [copies.as_path(), card.parent().unwrap()] {
    let mode = std::fs::metadata(folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "others may read {}", folder.display());
  }

  // The page saw no end of the first drag; a second one still works.
  let taken_photo = take(&mut app, &helper, PHOTO).await;
  assert_eq!(std::fs::read(&taken_photo).unwrap(), photo);
  assert_eq!(taken_photo.file_name().unwrap(), "beach.jpg");

  // Back into the window: a file like any other for the composer.
  let (x, y) = middle_of(&mut app, CARD).await;
  let composer = app.evaluate(COMPOSER_SCRIPT).await.unwrap();
  let (to_x, to_y) = (composer["x"].as_i64().unwrap(), composer["y"].as_i64().unwrap());
  run_helper(&helper, "carry", &[x, y, to_x, to_y]).await;
  wait_for_chips(&mut app, 1).await;
  click_send(&mut app).await;
  let sent_back = wait_for_file_from_carol(&mut alice, channel).await;
  assert_eq!(sent_back.size_bytes, HOSTILE_CONTENT.len() as u64);

  // Ended as by a logout, which gives the app no time to tidy up: the next start does.
  app.quit().await.unwrap();
  let mut app = session.launch(&stack.base_url).await.unwrap();
  app.wait_for_text("trip", Duration::from_secs(60)).await.unwrap();
  assert!(!copies.exists(), "decrypted copies outlived the next start");
}

/// Drags what `selector` shows to the helper's window and gives the one file it got.
async fn take(app: &mut DesktopApp, helper: &Path, selector: &str) -> PathBuf {
  let (x, y) = middle_of(app, selector).await;
  let output = run_helper(helper, "take", &[x, y]).await;
  let got: Value = serde_json::from_str(output.trim()).unwrap();
  let uris = got["uris"]
    .as_array()
    .unwrap_or_else(|| panic!("nothing arrived from {selector}: {got}\nlog:\n{}", app.log()));
  assert_eq!(uris.len(), 1, "{got}");
  reqwest::Url::parse(uris[0].as_str().unwrap())
    .unwrap()
    .to_file_path()
    .unwrap()
}

/// The middle of the last element `selector` finds, once there is one and it stays put.
async fn middle_of(app: &mut DesktopApp, selector: &str) -> (i64, i64) {
  let script = format!(
    "(() => {{ const rect = [...document.querySelectorAll({})].at(-1)?.getBoundingClientRect(); \
     return rect ? [Math.round(rect.left + rect.width / 2), Math.round(rect.top + rect.height / 2)] : null; }})()",
    json!(selector)
  );
  let deadline = Instant::now() + Duration::from_secs(60);
  let mut last = Value::Null;
  loop {
    let place = app.evaluate(&script).await.unwrap();
    if !place.is_null() && place == last {
      return (place[0].as_i64().unwrap(), place[1].as_i64().unwrap());
    }
    assert!(
      Instant::now() < deadline,
      "no {selector}: {:?}\nlog:\n{}",
      app.text().await,
      app.log()
    );
    last = place;
    tokio::time::sleep(Duration::from_millis(500)).await;
  }
}

async fn run_helper(helper: &Path, command: &str, numbers: &[i64]) -> String {
  let output = tokio::process::Command::new("python3")
    .arg(helper)
    .args([command, WINDOW_NAME])
    .args(numbers.iter().map(i64::to_string))
    .env("GDK_BACKEND", "x11")
    .output()
    .await
    .unwrap();
  assert!(
    output.status.success(),
    "{command}: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  String::from_utf8(output.stdout).unwrap()
}

async fn send(alice: &mut Peer, channel: ConversationId, name: &str, media_type: &str, content: &[u8]) {
  let file = OutgoingFile {
    file_name: name.into(),
    media_type: media_type.into(),
    content: content.to_vec(),
  };
  alice.client.send_file(channel, None, file).await.unwrap();
}

/// The file of the message Carol's app sent; Alice's own have her as the author.
async fn wait_for_file_from_carol(alice: &mut Peer, channel: ConversationId) -> AttachmentRef {
  let deadline = Instant::now() + Duration::from_secs(120);
  loop {
    alice.pump_reconnecting().await;
    let messages = alice.store.messages(channel, MessageFilter::TopLevel).unwrap();
    let maybe_file = messages
      .iter()
      .filter(|message| message.sender_user_id != alice.user_id())
      .find_map(|message| {
        attachments_of(&message.content)
          .first()
          .map(|file| (*file).clone())
      });
    if let Some(file) = maybe_file {
      return file;
    }
    assert!(Instant::now() < deadline, "the dropped file was never sent");
    tokio::time::sleep(Duration::from_millis(100)).await;
  }
}

/// A camera-sized photo.
async fn make_photo(helper: &Path) -> Vec<u8> {
  let directory = std::env::temp_dir().join(format!("teamcraft-e2e-drag-out-photo-{}", std::process::id()));
  let status = tokio::process::Command::new("python3")
    .arg(helper)
    .arg("photos")
    .arg(&directory)
    .arg("1")
    .status()
    .await
    .unwrap();
  assert!(status.success(), "the photo was not made");
  let entry = std::fs::read_dir(&directory).unwrap().next().unwrap().unwrap();
  let photo = std::fs::read(entry.path()).unwrap();
  std::fs::remove_dir_all(&directory).unwrap();
  photo
}
