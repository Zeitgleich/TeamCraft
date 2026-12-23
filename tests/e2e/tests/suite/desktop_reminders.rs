//! Reminders in the Linux desktop app (docs/reminders.md): one set on another device comes due in
//! the app, and "Done" there finishes it everywhere. The web client's flow is in `web_reminders.rs`.
//!
//! Needs the desktop app (tests/e2e/README.md, "The desktop app").

use std::time::Duration;

use teamcraft_client_api::reminders::ReminderCommand;
use teamcraft_e2e::desktop::DesktopSession;
use teamcraft_e2e::{Peer, Stack};

use crate::desktop_perf::sign_in_and_unlock;
use crate::web_reminders::{now_ms, reminders, run, sync_until};

const WAIT: Duration = Duration::from_secs(60);
const NOTE: &str = "water the plants";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reminder_from_another_device_comes_due_in_the_desktop_app() {
  let Some(session) = DesktopSession::start("reminders").await else {
    return;
  };
  let Some(stack) = Stack::builder().start().await else {
    return;
  };
  let mut phone = Peer::enroll(&stack, "carol").await;
  let mut app = session.launch(&stack.base_url).await.unwrap();
  sign_in_and_unlock(&session, &mut app).await;
  app.click("Saved").await.unwrap();
  app.click("Reminders").await.unwrap();
  app.wait_for_text("No reminders", WAIT).await.unwrap();

  let note = ReminderCommand::RemindOfNote {
    text: NOTE.to_owned(),
    due_at: now_ms() + 15_000,
  };
  run(&mut phone, note).await;
  assert_eq!(reminders(&phone).len(), 1);
  app.wait_for_text(NOTE, WAIT).await.unwrap();
  app
    .wait_for_text(&format!("Reminder: {NOTE}"), WAIT)
    .await
    .unwrap();

  app.click("Done").await.unwrap();
  app.wait_for_text("No reminders", WAIT).await.unwrap();
  sync_until(&mut phone, <[_]>::is_empty).await;
  app.quit().await.unwrap();
}
