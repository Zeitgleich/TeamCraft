//! What still has to reach the server: messages in the outbox, files going up, queued actions
//! (issue #158), problem reports and changed reminders. A mobile shell asks before it lets the OS
//! suspend the app: while anything is pending it keeps a background task (iOS) or schedules
//! network-constrained work (Android) that runs the sync loop until the queue is empty or the OS's
//! time is up.
//!
//! Everything counted here lives in the store, so it survives the process being killed; the next
//! start (or the next background run) sends it, and the client message ID makes a send whose answer
//! was lost arrive once (robustness.md, "Offline and queued actions").

use teamcraft_proto::ConversationId;

use crate::client::files::PendingUpload;
use crate::client::pending_action_count;
use crate::error::CoreError;
use crate::records::{self, OutboxEntry};
use crate::store::{LocalStore, Table};

/// Work waiting for the server; see the module docs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingWork {
  /// Messages in the outbox that will be sent again. Those the server refused for good wait for the
  /// user ("Try again" or "Delete") and aren't counted: no background run can send them.
  pub sends: usize,
  /// Messages whose files are still going up (not uploaded, not failed for good).
  pub uploads: usize,
  /// Read positions, acknowledgements, pins, presence and status changes in the queue.
  pub actions: usize,
  /// Problem reports not yet in their conversation's outbox (docs/bug-reports.md).
  pub reports: usize,
  /// Whether changed reminders wait for the upload of the account data (docs/reminders.md). Other
  /// account data can wait for the app: no other device rings for it.
  pub has_reminders: bool,
}

impl PendingWork {
  /// Reads what `store` holds; works while a runner owns the client.
  pub fn read(store: &impl LocalStore) -> Result<Self, CoreError> {
    let sends = records::outbox(store)?
      .iter()
      .filter(|entry: &&OutboxEntry| entry.maybe_last_error.is_none())
      .count();
    let uploads = records::list_json::<PendingUpload>(store, Table::PendingUploads)?
      .iter()
      // A draft's file that waits for its message is no work waiting for the server.
      .filter(|upload| upload.purpose.is_message() || upload.is_traveling())
      .filter(|upload| {
        upload
          .files
          .iter()
          .any(|file| file.maybe_done.is_none() && file.maybe_failure.is_none())
      })
      .count();
    let sync = records::load_sync_state(store)?;
    Ok(Self {
      sends,
      uploads,
      actions: pending_action_count(store)?,
      reports: crate::client::bug_reports::queued_reports(store)?.len(),
      has_reminders: sync.is_reminder_waiting && sync.is_key_bag_dirty,
    })
  }

  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }
}

/// One conversation's own messages in the outbox: a reply from a notification or the car shows
/// "sending" until none is left, and "failed" once the server refused one for good (#1972).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConversationOutbox {
  /// Messages that will be sent (again).
  pub sending: usize,
  /// Messages the server refused for good; they wait for the user's "Try again" or "Delete".
  pub failed: usize,
}

impl ConversationOutbox {
  pub fn read(store: &impl LocalStore, conversation: ConversationId) -> Result<Self, CoreError> {
    let entries = records::outbox(store)?;
    let mine = entries
      .iter()
      .filter(|entry| entry.conversation_id == conversation);
    let (failed, sending): (Vec<&OutboxEntry>, Vec<&OutboxEntry>) =
      mine.partition(|entry| entry.maybe_last_error.is_some());
    Ok(Self {
      sending: sending.len(),
      failed: failed.len(),
    })
  }
}
