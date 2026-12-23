//! "Remind me" and `/remind` (docs/reminders.md): the reminders follow the user in the encrypted
//! account data, and every device plans its alerts from there.
#![cfg(feature = "ui")]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use futures_util::future::join;
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_client_api::reminders::{
  LocalReminder, MAX_OPEN_REMINDERS, RemindedMessage, RemindedMessageStanding, Reminder, ReminderCommand,
  ReminderRefusal, ReminderSubject,
};
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::pending_work::PendingWork;
use teamcraft_core::runner::{RunnerCommand, RunnerSettings, SyncRunner};
use teamcraft_core::store::{LocalStore, MemoryStore, MessageFilter};
use teamcraft_core::ui_backend::{CoreChatBackend, CoreCommand};
use teamcraft_core::{CoreError, clock::Clock};
use teamcraft_proto::{ConversationId, MessageId};

use crate::common::{Peer, TestClient, backend_of, clock, link_device, settle};

const HOUR_MS: i64 = 3_600_000;

#[tokio::test]
async fn a_message_reminder_reaches_the_other_device_and_one_change_counts_for_both() {
  let server = FakeServer::new();
  let mut phone = Peer::enroll(&server, "Alice").await;
  let mut laptop = link_device(&mut phone).await;
  let (channel, message) = message_in_channel(&mut phone, "The invoice").await;
  let due_at = now() + HOUR_MS;

  run(&mut phone.client, remind(channel, message, due_at))
    .await
    .unwrap();
  sync(&mut phone.client, &mut laptop).await;
  let on_laptop = ui_of(&laptop);
  let listed = only_reminder(&on_laptop);
  assert_eq!((listed.due_at, listed.fires_at), (due_at, due_at));
  // The laptop doesn't know the channel yet, as after leaving it: no name and no text.
  assert_eq!(reminded(&listed).standing, RemindedMessageStanding::NoAccess);
  assert_eq!(reminded(&listed).conversation_name, "");
  assert_eq!(reminded(&listed).message, message);
  let on_phone = only_reminder(&backend_of(&phone));
  assert_eq!(reminded(&on_phone).standing, RemindedMessageStanding::Available);
  assert_eq!(reminded(&on_phone).body, "The invoice");
  assert_eq!(reminded(&on_phone).conversation_name, "work");
  assert_eq!(reminded(&on_phone).author_name, "Alice");

  // Shown on the phone: the laptop, awake later, stays quiet.
  let mark = on_laptop.reminders_mark();
  let shown = ReminderCommand::NoteShown {
    id: listed.id.clone(),
    due_at,
  };
  run(&mut phone.client, shown).await.unwrap();
  sync(&mut phone.client, &mut laptop).await;
  assert!(on_laptop.reminders_mark() > mark);
  assert!(only_reminder(&on_laptop).was_shown);

  // Snoozed on the laptop, it rings again on both.
  let snooze = ReminderCommand::Change {
    id: listed.id.clone(),
    due_at: due_at + HOUR_MS,
    maybe_text: None,
  };
  run(&mut laptop, snooze).await.unwrap();
  sync(&mut laptop, &mut phone.client).await;
  let snoozed = only_reminder(&backend_of(&phone));
  assert_eq!((snoozed.due_at, snoozed.was_shown), (due_at + HOUR_MS, false));

  run(&mut phone.client, ReminderCommand::Dismiss { id: listed.id })
    .await
    .unwrap();
  sync(&mut phone.client, &mut laptop).await;
  assert!(on_laptop.reminder_overview().reminders.is_empty());
}

#[tokio::test]
async fn a_second_reminder_of_a_message_moves_the_first() {
  let server = FakeServer::new();
  let mut phone = Peer::enroll(&server, "Alice").await;
  let mut laptop = link_device(&mut phone).await;
  let (channel, message) = message_in_channel(&mut phone, "The invoice").await;

  run(&mut phone.client, remind(channel, message, now() + HOUR_MS))
    .await
    .unwrap();
  sync(&mut phone.client, &mut laptop).await;
  run(&mut phone.client, remind(channel, message, now() + 2 * HOUR_MS))
    .await
    .unwrap();
  sync(&mut phone.client, &mut laptop).await;
  assert_eq!(only_reminder(&ui_of(&laptop)).due_at, now() + 2 * HOUR_MS);
}

#[tokio::test]
async fn an_edited_message_shows_as_it_is_and_a_deleted_one_no_longer() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let (channel, message) = message_in_channel(&mut alice, "The invoice").await;
  run(&mut alice.client, remind(channel, message, now() + HOUR_MS))
    .await
    .unwrap();
  let stored = alice
    .store
    .message_by_server_id(channel, message)
    .unwrap()
    .unwrap();

  alice
    .client
    .edit_message(channel, stored.client_message_id, "The second invoice")
    .await
    .unwrap();
  let ui = backend_of(&alice);
  assert_eq!(reminded(&only_reminder(&ui)).body, "The second invoice");

  alice
    .client
    .delete_message(channel, stored.client_message_id)
    .await
    .unwrap();
  settle(&mut [&mut alice]).await;
  let about = only_reminder(&ui);
  assert_eq!(reminded(&about).standing, RemindedMessageStanding::Deleted);
  assert_eq!(reminded(&about).body, "");
}

#[tokio::test]
async fn without_access_neither_the_name_nor_the_text_shows() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let (channel, message) = message_in_channel(&mut alice, "The invoice").await;
  run(&mut alice.client, remind(channel, message, now() + HOUR_MS))
    .await
    .unwrap();
  alice.client.leave_channel(channel, true).await.unwrap();
  settle(&mut [&mut alice]).await;

  let about = only_reminder(&backend_of(&alice));
  let message = reminded(&about);
  assert_eq!(message.standing, RemindedMessageStanding::NoAccess);
  assert_eq!(
    (message.conversation_name.as_str(), message.body.as_str()),
    ("", "")
  );
}

#[tokio::test]
async fn alarms_follow_the_servers_clock_when_the_devices_is_wrong() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let ui = backend_of(&alice);
  run(&mut alice.client, note("Call", now() + HOUR_MS))
    .await
    .unwrap();
  let mark = ui.reminders_mark();

  // This device's clock is ten minutes behind.
  server.report_clock_offset(600_000);
  alice.client.sync_account_data().await.unwrap();
  assert!(ui.reminders_mark() > mark, "the alarms are set again");
  let overview = ui.reminder_overview();
  assert_eq!(overview.server_offset_ms, 600_000);
  assert_eq!(overview.reminders[0].due_at, now() + HOUR_MS);
  assert_eq!(overview.reminders[0].fires_at, now() + HOUR_MS - 600_000);

  // A server naming next year moves them by a day at most.
  server.report_clock_offset(365 * 24 * HOUR_MS);
  alice.client.sync_account_data().await.unwrap();
  assert_eq!(ui.reminder_overview().server_offset_ms, 24 * HOUR_MS);
}

#[tokio::test]
async fn sleeping_phones_are_woken_for_a_change_but_not_for_one_shown() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  let before = server.device_wakes();
  run(&mut alice.client, note("Call", now() + HOUR_MS))
    .await
    .unwrap();
  alice.client.sync_account_data().await.unwrap();
  assert_eq!(server.device_wakes(), before + 1);

  let listed = only_reminder(&backend_of(&alice));
  let shown = ReminderCommand::NoteShown {
    id: listed.id.clone(),
    due_at: listed.due_at,
  };
  run(&mut alice.client, shown).await.unwrap();
  alice.client.sync_account_data().await.unwrap();
  assert_eq!(server.device_wakes(), before + 1);

  run(&mut alice.client, ReminderCommand::Dismiss { id: listed.id })
    .await
    .unwrap();
  alice.client.sync_account_data().await.unwrap();
  assert_eq!(server.device_wakes(), before + 2);
}

#[tokio::test]
async fn a_change_from_a_notification_goes_out_while_the_app_is_closed() {
  let server = FakeServer::new();
  let mut phone = Peer::enroll(&server, "Alice").await;
  run(&mut phone.client, note("Call", now() + HOUR_MS))
    .await
    .unwrap();
  let is_waiting = |store: &Arc<MemoryStore>| PendingWork::read(store).unwrap().has_reminders;
  assert!(is_waiting(&phone.store), "the app keeps background time for it");

  // What the phones run after Snooze or Done: the sync loop, until nothing waits any longer.
  let (runner, handle) = SyncRunner::new(phone.client, RunnerSettings::default(), Box::new(|| {}));
  let (drained, is_drained) = futures_channel::oneshot::channel();
  assert!(handle.send(RunnerCommand::Drain(drained)));
  let (client, ()) = join(runner.run(), async {
    is_drained.await.unwrap();
    handle.send(RunnerCommand::Stop);
  })
  .await;
  assert!(!is_waiting(&phone.store));
  assert!(!client.is_key_bag_dirty(), "the server has it");
}

#[tokio::test]
async fn the_limits_hold_and_local_reminders_are_taken_over_past_them() {
  let server = FakeServer::new();
  let mut alice = Peer::enroll(&server, "Alice").await;
  assert_refused(
    run(&mut alice.client, note(" ", now() + HOUR_MS)).await,
    ReminderRefusal::EmptyText,
  );
  assert_refused(
    run(&mut alice.client, note("Call", now() + 367 * 24 * HOUR_MS)).await,
    ReminderRefusal::TooFar,
  );
  for index in 0..MAX_OPEN_REMINDERS {
    run(&mut alice.client, note(&format!("Call {index}"), now() + HOUR_MS))
      .await
      .unwrap();
  }
  assert_refused(
    run(&mut alice.client, note("One more", now() + HOUR_MS)).await,
    ReminderRefusal::TooMany,
  );

  let local = || ReminderCommand::TakeOverLocal {
    notes: vec![
      LocalReminder {
        due_at: now() - HOUR_MS,
        text: "Overdue".into(),
      },
      LocalReminder {
        due_at: now() + HOUR_MS,
        text: "  ".into(),
      },
    ],
  };
  run(&mut alice.client, local()).await.unwrap();
  run(&mut alice.client, local()).await.unwrap();
  let reminders = backend_of(&alice).reminder_overview().reminders;
  assert_eq!(reminders.len(), MAX_OPEN_REMINDERS + 1);
  assert_eq!(
    reminders[0].subject,
    ReminderSubject::Note {
      text: "Overdue".into()
    }
  );
}

fn now() -> i64 {
  clock().now_ms()
}

fn remind(conversation: ConversationId, message: MessageId, due_at: i64) -> ReminderCommand {
  ReminderCommand::RemindOfMessage {
    conversation,
    message,
    due_at,
  }
}

fn note(text: &str, due_at: i64) -> ReminderCommand {
  ReminderCommand::RemindOfNote {
    text: text.to_owned(),
    due_at,
  }
}

async fn message_in_channel(peer: &mut Peer, text: &str) -> (ConversationId, MessageId) {
  let space = peer.space().await;
  let channel = peer.client.create_channel(space, "work").await.unwrap();
  peer.client.send_text(channel, None, text).await.unwrap();
  let sent = peer
    .store
    .messages(channel, MessageFilter::TopLevel)
    .unwrap()
    .pop()
    .unwrap();
  (channel, sent.maybe_server_id.unwrap())
}

async fn run(client: &mut TestClient, command: ReminderCommand) -> Result<(), CoreError> {
  client.run_ui_command(CoreCommand::Reminder(command)).await
}

async fn sync(from: &mut TestClient, to: &mut TestClient) {
  from.sync_account_data().await.unwrap();
  to.sync_account_data().await.unwrap();
}

fn ui_of(client: &TestClient) -> CoreChatBackend<Arc<MemoryStore>> {
  CoreChatBackend::new(client.store().clone(), client.user_id(), clock())
}

fn only_reminder(ui: &CoreChatBackend<Arc<MemoryStore>>) -> Reminder {
  let mut reminders = ui.reminder_overview().reminders;
  assert_eq!(reminders.len(), 1);
  reminders.remove(0)
}

fn reminded(reminder: &Reminder) -> &RemindedMessage {
  match &reminder.subject {
    ReminderSubject::Message(message) => message,
    ReminderSubject::Note { .. } => panic!("not about a message"),
  }
}

fn assert_refused(result: Result<(), CoreError>, refusal: ReminderRefusal) {
  assert!(
    matches!(result, Err(CoreError::ReminderRefused(found)) if found == refusal),
    "{result:?}"
  );
}
