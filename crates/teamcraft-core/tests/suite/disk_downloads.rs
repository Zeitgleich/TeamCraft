//! Downloads to disk that stream and resume (issue #153): an interrupted download continues where
//! it broke off, also after a restart; a blob that isn't the announced one never reaches the disk.
#![cfg(all(feature = "ui", not(target_arch = "wasm32")))]
// Test helpers outside `#[test]` functions panic on failure like the tests themselves.
#![allow(clippy::unwrap_used)]

use crate::common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use common::{Peer, backend_of, run_commands, settle};
use teamcraft_client_api::actions::{
  FileFailure, FileSource, FileTransfer, MessagePriority, OutgoingFile, OutgoingMessage,
};
use teamcraft_client_api::backend::ChatBackend;
use teamcraft_core::ClientSettings;
use teamcraft_core::api::fake::FakeServer;
use teamcraft_core::client::disk_downloads::{DownloadStatus, download_record, download_records};
use teamcraft_core::client::files::{UploadRetrySettings, attachments_of};
use teamcraft_core::clock::ManualClock;
use teamcraft_core::downloads::{DownloadControl, Downloads, OpenRequest};
use teamcraft_core::records;
use teamcraft_core::retry::JitterMode;
use teamcraft_core::store::{LocalStore, MessageFilter};
use teamcraft_proto::{AttachmentId, ConversationId, MessageId};

const MIB: u64 = 1024 * 1024;
const FILE_BYTES: usize = 3 * MIB as usize;
const START_MS: i64 = 1_800_000_000_000;

#[tokio::test]
async fn an_interrupted_download_continues_where_it_broke_off() {
  let mut setup = Setup::new("resume").await;
  setup.server.cut_next_download_after(MIB);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);

  setup.run(&mut downloads).await;
  let record = download_record(setup.bob.client.store(), setup.attachment)
    .unwrap()
    .unwrap();
  assert_eq!(record.status, DownloadStatus::Waiting, "waits for its retry");
  assert_eq!(
    setup.transfer(),
    FileTransfer::Failed {
      reason: FileFailure::Network
    },
    "the card says why meanwhile"
  );

  // Not before its retry is due.
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0]);
  setup.clock.advance(2_000);
  setup.run(&mut downloads).await;

  assert_eq!(setup.server.download_starts(), vec![0, MIB]);
  setup.assert_saved();
}

#[tokio::test]
async fn a_download_the_app_left_running_continues_after_a_restart() {
  let mut setup = Setup::new("restart").await;
  setup.server.cut_next_download_after(MIB + 5);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  // The retry starts, and the app is killed before it read anything.
  setup.clock.advance(2_000);
  let started = setup
    .bob
    .client
    .start_download_to_disk(setup.channel, setup.attachment)
    .await
    .unwrap();
  drop(started);
  drop(downloads);

  // The app starts again with nothing queued.
  let mut downloads = Downloads::new(1);
  setup.run(&mut downloads).await;

  assert_eq!(setup.server.download_starts(), vec![0, MIB + 5]);
  setup.assert_saved();
}

#[tokio::test]
async fn a_storage_that_ignores_the_range_sends_everything_again() {
  let mut setup = Setup::new("no-range").await;
  setup.server.cut_next_download_after(MIB);
  setup.server.ignore_download_ranges(true);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  setup.clock.advance(2_000);
  setup.run(&mut downloads).await;

  setup.assert_saved();
}

#[tokio::test]
async fn a_tampered_blob_never_reaches_the_disk() {
  let mut setup = Setup::new("tampered").await;
  setup.server.tamper_blobs();
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;

  assert_eq!(
    setup.transfer(),
    FileTransfer::Failed {
      reason: FileFailure::Corrupted
    }
  );
  let files: Vec<_> = std::fs::read_dir(&setup.directory)
    .map(|entries| entries.flatten().filter(|entry| entry.path().is_file()).collect())
    .unwrap_or_default();
  assert!(
    files.is_empty(),
    "no plaintext and no partial file left: {files:?}"
  );
  assert_eq!(setup.partial_files(), 0);
}

#[tokio::test]
async fn a_download_that_keeps_failing_stops_for_the_user() {
  let mut setup = Setup::new("gives-up").await;
  for _ in 0..3 {
    setup.server.cut_next_download_after(1000);
  }
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  for _ in 0..3 {
    setup.run(&mut downloads).await;
    setup.clock.advance(60_000);
  }
  assert_eq!(
    setup.transfer(),
    FileTransfer::Failed {
      reason: FileFailure::Network
    }
  );
  assert_eq!(setup.server.download_starts(), vec![0, 1000, 2000]);

  // The user's retry continues once more from where the last attempt stopped.
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0, 1000, 2000, 3000]);
  setup.assert_saved();
  assert_eq!(download_records(setup.bob.client.store()).unwrap().len(), 1);
}

#[tokio::test]
async fn a_save_that_failed_on_an_outage_resumes_when_the_network_is_back() {
  let mut setup = Setup::new("outage").await;
  for _ in 0..3 {
    setup.server.cut_next_download_after(1000);
  }
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  for _ in 0..3 {
    setup.run(&mut downloads).await;
    setup.clock.advance(60_000);
  }
  assert!(matches!(setup.status(), DownloadStatus::Failed { .. }));

  // Nothing happens by itself while no connection came back.
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0, 1000, 2000]);

  downloads.network_back();
  setup.run(&mut downloads).await;
  assert_eq!(
    setup.server.download_starts(),
    vec![0, 1000, 2000, 3000],
    "continues with a Range from the partial file"
  );
  setup.assert_saved();
}

/// What every app's loop calls after a reconnect and on a network change (#2835).
#[tokio::test]
async fn the_network_coming_back_sends_what_waited_and_continues_failed_saves() {
  let mut setup = Setup::new("network-back").await;
  let bob_ui = backend_of(&setup.bob);
  for _ in 0..3 {
    setup.server.cut_next_download_after(1000);
  }
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  for _ in 0..3 {
    setup.run(&mut downloads).await;
    setup.clock.advance(60_000);
  }
  setup.server.set_offline(setup.bob.client.user_id(), true);
  bob_ui.post_message(setup.channel, None, "written on the train");
  run_commands(&mut setup.bob, &bob_ui).await;
  for _ in 0..3 {
    setup.bob.client.flush_outbox().await.unwrap();
    setup.clock.advance(100);
  }

  // Online again, but both still wait out their pauses.
  setup.server.set_offline(setup.bob.client.user_id(), false);
  setup.bob.client.flush_outbox().await.unwrap();
  setup.run(&mut downloads).await;
  assert_eq!(outbox_len(&setup), 1);
  assert_eq!(setup.server.download_starts(), vec![0, 1000, 2000]);

  setup.bob.client.network_back(&mut downloads);
  setup.bob.client.flush_outbox().await.unwrap();
  setup.run(&mut downloads).await;
  assert_eq!(outbox_len(&setup), 0);
  assert_eq!(setup.server.download_starts(), vec![0, 1000, 2000, 3000]);
  setup.assert_saved();
}

#[tokio::test]
async fn a_failed_save_resumes_once_per_reconnect_and_not_after_the_age_limit() {
  let mut setup = Setup::new("outage-rounds").await;
  for _ in 0..6 {
    setup.server.cut_next_download_after(1000);
  }
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  for _ in 0..3 {
    setup.run(&mut downloads).await;
    setup.clock.advance(60_000);
  }
  // The outage lasts: one round of attempts per reconnect, then it waits for the next one.
  downloads.network_back();
  for _ in 0..3 {
    setup.run(&mut downloads).await;
    setup.clock.advance(60_000);
  }
  assert_eq!(setup.server.download_starts().len(), 6);
  assert!(matches!(setup.status(), DownloadStatus::Failed { .. }));
  setup.run(&mut downloads).await;
  assert_eq!(
    setup.server.download_starts().len(),
    6,
    "no loop without a reconnect"
  );

  setup.clock.advance(25 * 60 * 60 * 1000);
  downloads.network_back();
  setup.run(&mut downloads).await;
  assert_eq!(
    setup.server.download_starts().len(),
    6,
    "too old to resume by itself"
  );
}

#[tokio::test]
async fn a_failure_the_user_has_to_look_at_does_not_resume() {
  let mut setup = Setup::new("no-resume").await;
  setup.server.tamper_blobs();
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0]);

  downloads.network_back();
  setup.run(&mut downloads).await;
  assert_eq!(
    setup.server.download_starts(),
    vec![0],
    "a corrupt blob stays failed"
  );

  // A cancel stays cancelled too.
  downloads.control(setup.attachment, DownloadControl::Cancel);
  setup.run(&mut downloads).await;
  downloads.network_back();
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0]);
}

#[tokio::test]
async fn a_paused_download_waits_for_the_user_and_continues_from_its_partial_file() {
  let mut setup = Setup::new("pause").await;
  setup.server.cut_next_download_after(MIB);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;

  downloads.control(setup.attachment, DownloadControl::Pause);
  setup.run(&mut downloads).await;
  assert_eq!(setup.status(), DownloadStatus::Paused);
  assert_eq!(
    setup.transfer(),
    FileTransfer::Remote,
    "the card offers the download again"
  );
  assert_eq!(setup.partial_files(), 1, "what arrived stays");
  // Its retry would have been due: a paused download doesn't come back by itself.
  setup.clock.advance(60_000);
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0]);

  downloads.control(setup.attachment, DownloadControl::Resume);
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0, MIB]);
  setup.assert_saved();
}

#[tokio::test]
async fn pausing_a_running_download_stops_its_transfer() {
  let mut setup = Setup::new("pause-running").await;
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  downloads.start_due(&mut setup.bob.client).await;
  assert!(downloads.is_running());

  downloads.control(setup.attachment, DownloadControl::Pause);
  setup.run(&mut downloads).await;
  assert!(!downloads.is_running());
  assert_eq!(setup.status(), DownloadStatus::Paused);
}

#[tokio::test]
async fn a_cancelled_download_deletes_what_arrived_and_starts_over_when_asked_again() {
  let mut setup = Setup::new("cancel").await;
  setup.server.cut_next_download_after(MIB);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;

  downloads.control(setup.attachment, DownloadControl::Cancel);
  setup.run(&mut downloads).await;
  assert_eq!(setup.status(), DownloadStatus::Cancelled);
  assert_eq!(setup.partial_files(), 0);
  assert_eq!(setup.transfer(), FileTransfer::Remote);

  downloads.control(setup.attachment, DownloadControl::Resume);
  setup.run(&mut downloads).await;
  assert_eq!(setup.server.download_starts(), vec![0, 0]);
  setup.assert_saved();
}

#[tokio::test]
async fn a_saved_file_opens_from_its_record_and_leaves_the_list_when_removed() {
  let mut setup = Setup::new("open").await;
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  let FileTransfer::Local { path } = setup.transfer() else {
    panic!("not saved");
  };

  downloads.control(setup.attachment, DownloadControl::Reveal);
  downloads.control(setup.attachment, DownloadControl::Open);
  setup.run(&mut downloads).await;
  assert_eq!(
    downloads.take_opens(),
    vec![
      OpenRequest {
        path: PathBuf::from(&path),
        is_reveal: true
      },
      OpenRequest {
        path: PathBuf::from(&path),
        is_reveal: false
      },
    ]
  );
  assert!(downloads.take_opens().is_empty());

  downloads.control(setup.attachment, DownloadControl::Forget);
  setup.run(&mut downloads).await;
  assert!(download_records(setup.bob.client.store()).unwrap().is_empty());
  assert!(std::fs::metadata(&path).is_ok(), "the saved file stays");
}

#[tokio::test]
async fn a_download_marked_to_open_when_done_opens_once_when_saved() {
  let mut setup = Setup::new("open-when-done").await;
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  downloads.start_due(&mut setup.bob.client).await;
  downloads.control(setup.attachment, DownloadControl::OpenWhenDone);
  setup.run(&mut downloads).await;
  assert!(
    downloads.take_opens().is_empty(),
    "nothing opens before it is saved"
  );

  // The host's next turn picks the finished download up.
  setup.run(&mut downloads).await;
  let FileTransfer::Local { path } = setup.transfer() else {
    panic!("not saved");
  };
  assert_eq!(
    downloads.take_opens(),
    vec![OpenRequest {
      path: PathBuf::from(path),
      is_reveal: false
    }]
  );
  setup.run(&mut downloads).await;
  assert!(downloads.take_opens().is_empty(), "the mark is used up");
}

#[tokio::test]
async fn the_open_when_done_mark_can_be_taken_back_and_a_cancel_drops_it() {
  let mut setup = Setup::new("open-when-done-off").await;
  setup.server.cut_next_download_after(MIB);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  downloads.control(setup.attachment, DownloadControl::Pause);
  downloads.control(setup.attachment, DownloadControl::OpenWhenDone);
  downloads.control(setup.attachment, DownloadControl::KeepClosed);
  setup.run(&mut downloads).await;
  downloads.control(setup.attachment, DownloadControl::Resume);
  setup.run(&mut downloads).await;
  setup.run(&mut downloads).await;
  assert!(downloads.take_opens().is_empty(), "the mark was taken back");

  // Marked, then cancelled: asking again later doesn't open it.
  let mut setup = Setup::new("open-when-done-cancel").await;
  setup.server.cut_next_download_after(MIB);
  let mut downloads = Downloads::new(1);
  downloads.save(setup.channel, setup.attachment);
  setup.run(&mut downloads).await;
  downloads.control(setup.attachment, DownloadControl::OpenWhenDone);
  downloads.control(setup.attachment, DownloadControl::Cancel);
  setup.run(&mut downloads).await;
  downloads.control(setup.attachment, DownloadControl::Resume);
  setup.run(&mut downloads).await;
  setup.run(&mut downloads).await;
  assert!(downloads.take_opens().is_empty(), "a cancel drops the mark");
}

#[tokio::test]
async fn a_copy_for_another_app_is_no_download_of_the_users() {
  let mut setup = Setup::new("copy").await;
  let folder = setup.directory.join("dragged");
  let mut downloads = Downloads::new(1);

  let copy = setup.copy(&mut downloads, "archive.bin", &folder).await.unwrap();

  assert_eq!(copy, folder.join("archive.bin"));
  assert!(std::fs::read(&copy).unwrap() == sample(), "the copy is whole");
  assert_eq!(setup.partial_files(), 0);
  assert!(download_records(setup.bob.client.store()).unwrap().is_empty());
  assert_eq!(
    setup.transfer(),
    FileTransfer::Remote,
    "the card still offers to save it"
  );
}

#[tokio::test]
async fn a_copy_never_leaves_its_folder_whatever_its_sender_named_it() {
  let mut setup = Setup::new("copy-names").await;
  let folder = setup.directory.join("dragged");
  let mut downloads = Downloads::new(1);
  for name in [
    "../../outside.txt",
    "/etc/outside.txt",
    "..",
    ".",
    "",
    "a\0b.txt",
    "invoice\u{202e}fdp.exe",
    "line\nbreak.txt",
  ] {
    let copy = setup.copy(&mut downloads, name, &folder).await.unwrap();
    assert_eq!(copy.parent(), Some(folder.as_path()), "{name:?} left the folder");
    let kept = copy.file_name().unwrap().to_str().unwrap();
    assert!(
      !kept.is_empty()
        && !kept
          .chars()
          .any(|c| c.is_control() || c == '\u{202e}' || c == '/'),
      "{name:?} became {kept:?}"
    );
  }
}

#[tokio::test]
async fn a_tampered_blob_is_never_copied() {
  let mut setup = Setup::new("copy-tampered").await;
  setup.server.tamper_blobs();
  let folder = setup.directory.join("dragged");
  let mut downloads = Downloads::new(1);

  assert!(setup.copy(&mut downloads, "archive.bin", &folder).await.is_err());

  let left = std::fs::read_dir(&folder).map(Iterator::count).unwrap_or(0);
  assert_eq!(left, 0, "no plaintext left");
  assert_eq!(setup.partial_files(), 0);
}

/// Alice sends Bob a file of [`FILE_BYTES`]; Bob's downloads go into a folder of their own.
struct Setup {
  server: FakeServer,
  bob: Peer,
  clock: Arc<ManualClock>,
  channel: ConversationId,
  message: MessageId,
  attachment: AttachmentId,
  directory: PathBuf,
}

impl Setup {
  async fn new(name: &str) -> Self {
    let server = FakeServer::new();
    let clock = Arc::new(ManualClock::new(START_MS));
    let directory = std::env::temp_dir().join(format!("teamcraft-disk-{name}-{}", std::process::id()));
    let staging = directory.join("staging");
    let settings = ClientSettings {
      upload_retry: UploadRetrySettings {
        retry_after: Duration::from_secs(2),
        retry_max: Duration::from_secs(10),
        max_attempts: 3,
        jitter: JitterMode::None,
        ..UploadRetrySettings::default()
      },
      maybe_upload_staging_dir: Some(staging),
      maybe_download_dir: Some(directory.clone()),
      ..common::settings()
    };
    let mut alice = Peer::enroll(&server, "Alice").await;
    let mut bob =
      Peer::enroll_on_clock(server.add_user("Bob"), "Bob", settings, Box::new(clock.clone())).await;
    let channel = alice
      .client
      .create_channel(alice.space().await, "files")
      .await
      .unwrap();
    alice
      .client
      .add_member(channel, bob.client.user_id())
      .await
      .unwrap();
    settle(&mut [&mut alice, &mut bob]).await;
    let alice_ui = backend_of(&alice);
    alice_ui.send_message(OutgoingMessage {
      maybe_client_message_id: None,
      conversation: channel,
      maybe_thread: None,
      body: String::new(),
      maybe_reply_to: None,
      maybe_reply_attachment: None,
      priority: MessagePriority::Normal,
      wants_acknowledgement: false,
      is_silent: false,
      also_send_to_channel: false,
      files: vec![OutgoingFile {
        file_name: "archive.bin".into(),
        media_type: "application/octet-stream".into(),
        source: FileSource::Bytes { bytes: sample() },
        maybe_thumbnail: None,
        maybe_duration_ms: None,
        maybe_waveform: None,
        maybe_draft_id: None,
        maybe_motion: None,
      }],
      link_preview: Default::default(),
    });
    run_commands(&mut alice, &alice_ui).await;
    settle(&mut [&mut alice, &mut bob]).await;
    let bob_ui = backend_of(&bob);
    let count = bob_ui.message_count(channel);
    let message = bob_ui.messages(channel, count - 1, 1).remove(0).id;
    let attachment = bob_ui.message_extras(channel, &[message])[0].files[0]
      .file_id
      .parse()
      .unwrap();
    Self {
      server,
      bob,
      clock,
      channel,
      message,
      attachment,
      directory,
    }
  }

  /// Starts what is due and waits for everything started to finish.
  async fn run(&mut self, downloads: &mut Downloads) {
    downloads.start_due(&mut self.bob.client).await;
    while downloads.is_running() {
      let finished = downloads.next_finished().await;
      Downloads::finish(&mut self.bob.client, finished);
    }
  }

  /// Copies the file into `folder` as if its sender had named it `name`.
  async fn copy(&mut self, downloads: &mut Downloads, name: &str, folder: &Path) -> Result<PathBuf, String> {
    let message = self
      .bob
      .client
      .store()
      .messages(self.channel, MessageFilter::All)
      .unwrap();
    let mut reference = message
      .iter()
      .flat_map(|message| attachments_of(&message.content))
      .find(|file| file.attachment_id == self.attachment)
      .unwrap()
      .clone();
    name.clone_into(&mut reference.file_name);
    let copied = Rc::new(RefCell::new(None));
    let result = Rc::clone(&copied);
    let deliver = Box::new(move |outcome| *result.borrow_mut() = Some(outcome));
    downloads.copy_into(reference, folder.to_owned(), deliver);
    self.run(downloads).await;
    copied.take().unwrap()
  }

  fn status(&self) -> DownloadStatus {
    download_record(self.bob.client.store(), self.attachment)
      .unwrap()
      .unwrap()
      .status
  }

  fn transfer(&self) -> FileTransfer {
    backend_of(&self.bob).message_extras(self.channel, &[self.message])[0].files[0]
      .transfer
      .clone()
  }

  fn assert_saved(&self) {
    let FileTransfer::Local { path } = self.transfer() else {
      panic!("not saved: {:?}", self.transfer());
    };
    assert!(
      std::fs::read(&path).unwrap() == sample(),
      "the file arrives whole"
    );
    assert_eq!(self.partial_files(), 0, "the partial file is gone");
  }

  fn partial_files(&self) -> usize {
    std::fs::read_dir(self.directory.join("staging").join("partial-downloads"))
      .map(|entries| entries.count())
      .unwrap_or(0)
  }
}

impl Drop for Setup {
  fn drop(&mut self) {
    // Deliberately ignored: a test that failed may have left nothing.
    let _ = std::fs::remove_dir_all(&self.directory);
  }
}

fn outbox_len(setup: &Setup) -> usize {
  records::outbox(setup.bob.client.store()).unwrap().len()
}

fn sample() -> Vec<u8> {
  (0..FILE_BYTES).map(|index| (index * 7 % 251) as u8).collect()
}
