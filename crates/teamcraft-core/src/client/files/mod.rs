//! Files beyond single attachments: sending text with several files (uploads resume per file
//! after a restart or network loss), downloading to disk, and share links (e2ee.md §4.5.1).

mod download;
mod limits;
mod queue;
mod retry;
mod saving;
mod sealing;
mod share;
mod staging;
mod upload;

pub use self::download::{DiskDownload, forget_deleted_downloads};
#[cfg(not(target_arch = "wasm32"))]
pub use self::queue::StagedFile;
pub(super) use self::queue::{announced_attachment, queue_abandon};
pub use self::queue::{
  cancel_pending_file, cancel_pending_upload, failed_uploads, failed_uploads_prefix, pending_upload,
  retry_upload, save_pending_upload,
};
pub use self::retry::{RetryCause, UploadRetry, UploadRetrySettings, UploadSlot};
pub use self::share::{ShareLinkSettings, StoredShareLink, share_links};
#[cfg(not(target_arch = "wasm32"))]
pub use self::staging::sweep_staged_copies;
pub(super) use self::upload::{BlobRequest, UploadError, UploadTarget};
pub use self::upload::{BlobUpload, UploadStep};

use serde::{Deserialize, Serialize};

use teamcraft_proto::{AttachmentId, Base64Bytes, ClientMessageId, ConversationId, ThreadId};

use crate::api::ApiError;
use crate::client::upload_parts::PartsUpload;
use crate::error::CoreError;
use crate::records;
use crate::store::{AttachmentRef, ImageDimensions, LocalStore, MessageContent, MessageFilter, Table};

/// Files of an outbox message that aren't uploaded yet; the message waits until they are. A file
/// attached to a draft (#1220) waits here too, under its own ID, until it is up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingUpload {
  pub conversation_id: ConversationId,
  /// The message's ID, or for a draft's file the file's ID.
  pub client_message_id: ClientMessageId,
  pub files: Vec<PendingFile>,
  #[serde(default, skip_serializing_if = "UploadPurpose::is_message")]
  pub purpose: UploadPurpose,
}

/// What an upload is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadPurpose {
  /// The files of a message in the outbox.
  #[default]
  Message,
  /// One file attached to a draft (#1220). Once up it moves into the account data, so the draft's
  /// other devices have it; until then (or for good, see `is_local`) it is this device's.
  Draft {
    #[serde(rename = "thread_id", default, skip_serializing_if = "Option::is_none")]
    maybe_thread: Option<ThreadId>,
    added_at_ms: i64,
    /// Stays on this device until it is sent: the drafts already carried as many files as travel
    /// (`account_data::MAX_DRAFT_FILES`) when it was attached.
    #[serde(default)]
    is_local: bool,
  },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFile {
  pub file_name: String,
  pub media_type: String,
  pub source: UploadSource,
  pub size_bytes: u64,
  /// Set once uploaded.
  #[serde(rename = "done", default, skip_serializing_if = "Option::is_none")]
  pub maybe_done: Option<AttachmentRef>,
  #[serde(rename = "failure", default, skip_serializing_if = "Option::is_none")]
  pub maybe_failure: Option<TransferFailure>,
  /// The server's upload slot once announced. A retry uploads into the same slot instead of
  /// announcing a new attachment: every announcement counts against the user's unfinished uploads
  /// until it completes or expires, so retrying with new ones ends in 409 Conflict.
  #[serde(rename = "slot", default, skip_serializing_if = "Option::is_none")]
  pub maybe_slot: Option<UploadSlot>,
  /// Failed attempts and when the next one is due.
  #[serde(default, skip_serializing_if = "UploadRetry::is_fresh")]
  pub retry: UploadRetry,
  /// The app's own thumbnail, used when it is within [`MAX_APP_THUMBNAIL_BYTES`] (see
  /// `OutgoingFile`). Without one, the core's is kept here once the upload started. The pending
  /// message shows it.
  #[serde(rename = "thumbnail", default, skip_serializing_if = "Option::is_none")]
  pub maybe_thumbnail: Option<Base64Bytes>,
  /// The picture's upright size, so the pending message reserves the space the sent one takes.
  #[serde(rename = "dimensions", default, skip_serializing_if = "Option::is_none")]
  pub maybe_dimensions: Option<ImageDimensions>,
  /// The video's length, from the sender's app; it goes into the attachment's details.
  #[serde(rename = "duration_ms", default, skip_serializing_if = "Option::is_none")]
  pub maybe_duration_ms: Option<u64>,
  /// A voice message's waveform, from the sender's app; it goes into the attachment's details.
  #[serde(rename = "waveform", default, skip_serializing_if = "Option::is_none")]
  pub maybe_waveform: Option<Base64Bytes>,
  /// A large file's upload in parts once announced: a restart continues at its next part.
  #[serde(rename = "parts", default, skip_serializing_if = "Option::is_none")]
  pub maybe_parts: Option<PartsUpload>,
  /// Announced as a draft's file (#1220): the server holds it for the draft, and deletes it later
  /// unless it is kept. A message keeps its held files before it goes out.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_held: bool,
  /// What the file is to its message: one of its files, or the motion part of the picture listed
  /// right before it (issue #2181).
  #[serde(default, skip_serializing_if = "FileRole::is_attachment")]
  pub role: FileRole,
}

/// What a [`PendingFile`] is to its message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRole {
  /// One of the message's files.
  #[default]
  Attachment,
  /// The motion of the Live Photo or Motion Photo listed right before it (issue #2181): it goes
  /// into that picture's details, not into the message's files. The message waits for both; when
  /// the motion fails for good the picture goes alone, and the sender sees the motion as not sent.
  Motion,
}

/// Largest thumbnail an app may hand in: as large as the core's own (the message carries it); a
/// bigger one is dropped and the file goes without.
pub const MAX_APP_THUMBNAIL_BYTES: usize = crate::thumbnail::MAX_THUMBNAIL_BYTES;

/// Where an upload reads from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadSource {
  /// Kept in the (encrypted) local store until uploaded.
  Bytes { bytes: Base64Bytes },
  /// A file on this device, read when uploading.
  Path { path: String },
  /// A file the user picked in the browser, read in slices while it goes up
  /// ([`crate::picked_files`]).
  Picked { handle: String },
}

/// Progress of a file on this device, keyed by attachment ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TransferState {
  Downloading { total_bytes: u64 },
  Local { path: String },
  Failed { reason: TransferFailure },
}

/// Why a file didn't make it, kept with the file so its card can say so (issue #807). Stored in the
/// local store: variants are only added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferFailure {
  TooLarge,
  /// The transfer failed on the network, or the server or the storage answered with an error.
  Network,
  /// The blob doesn't match what the sender encrypted (tampered or corrupted): not decrypted.
  Corrupted,
  /// Reading or writing the file on this device failed.
  LocalFile,
  /// The file storage (or the server) answered "unavailable" (503): an outage that a later retry
  /// gets through.
  StorageUnavailable,
  /// The server doesn't have the file (any more), or doesn't give it to this user (404).
  Missing,
  /// A captive portal answered, or the connection's certificate isn't trusted.
  Intercepted,
}

impl PendingFile {
  /// A file nothing was done for yet: to upload, as one of its message's files.
  pub fn new(file_name: String, media_type: String, source: UploadSource, size_bytes: u64) -> Self {
    Self {
      file_name,
      media_type,
      source,
      size_bytes,
      maybe_done: None,
      maybe_failure: None,
      maybe_slot: None,
      retry: UploadRetry::default(),
      maybe_thumbnail: None,
      maybe_dimensions: None,
      maybe_duration_ms: None,
      maybe_waveform: None,
      maybe_parts: None,
      is_held: false,
      role: FileRole::Attachment,
    }
  }

  /// Whether this device still has the file's content to upload: a draft's file that another
  /// device removed was only at the server.
  fn has_source(&self) -> bool {
    match &self.source {
      UploadSource::Bytes { bytes } => {
        !bytes.as_slice().is_empty() || self.maybe_failure != Some(TransferFailure::Missing)
      },
      UploadSource::Path { .. } | UploadSource::Picked { .. } => true,
    }
  }
}

impl UploadPurpose {
  pub fn is_message(&self) -> bool {
    matches!(self, Self::Message)
  }
}

impl FileRole {
  pub fn is_attachment(&self) -> bool {
    *self == Self::Attachment
  }
}

/// Every file of a conversation's messages: single-file messages and files sent with text.
pub fn attachments_of(content: &MessageContent) -> Vec<&AttachmentRef> {
  match content {
    MessageContent::File { attachment } => vec![attachment],
    MessageContent::Text { meta, .. } => meta.attachments.iter().collect(),
    _ => Vec::new(),
  }
}

/// The file of a message with this attachment ID: one of its files or a picture's motion part.
pub fn find_file(content: &MessageContent, attachment: AttachmentId) -> Option<&AttachmentRef> {
  attachments_of(content)
    .into_iter()
    .find_map(|file| file.find(attachment))
}

pub fn transfer_state(
  store: &impl LocalStore,
  attachment: AttachmentId,
) -> Result<Option<TransferState>, CoreError> {
  records::get_json(store, Table::FileTransfers, &attachment.to_string())
}

fn set_transfer(
  store: &impl LocalStore,
  attachment: AttachmentId,
  state: &TransferState,
) -> Result<(), CoreError> {
  records::put_json(store, Table::FileTransfers, &attachment.to_string(), state)
}

fn find_attachment(
  store: &impl LocalStore,
  conversation: ConversationId,
  attachment: AttachmentId,
) -> Result<Option<AttachmentRef>, CoreError> {
  Ok(
    store
      .messages(conversation, MessageFilter::All)?
      .iter()
      .find_map(|message| find_file(&message.content, attachment).cloned()),
  )
}

/// What a failed download says about where it failed: the card names it instead of a bare
/// "Transfer failed" (issue #807).
pub(crate) fn failure_of(error: &CoreError) -> TransferFailure {
  match error {
    CoreError::Api(ApiError::BlobTooLarge { .. }) => TransferFailure::TooLarge,
    CoreError::Api(ApiError::Intercepted { .. }) => TransferFailure::Intercepted,
    CoreError::Api(api) if api.is_not_found() || is_status(api, 410) => TransferFailure::Missing,
    CoreError::Api(_) if RetryCause::of(error) == RetryCause::StorageUnavailable => {
      TransferFailure::StorageUnavailable
    },
    CoreError::Api(_) => TransferFailure::Network,
    CoreError::Attachment(_) => TransferFailure::Corrupted,
    CoreError::Corrupt(message) if message.contains("hash") => TransferFailure::Corrupted,
    _ => TransferFailure::LocalFile,
  }
}

pub(super) fn is_status(error: &ApiError, status: u16) -> bool {
  matches!(error, ApiError::Status { status: actual, .. } if *actual == status)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;

  #[test]
  fn oversized_blobs_are_a_too_large_failure_not_a_network_one() {
    let error = CoreError::Api(ApiError::BlobTooLarge { max_bytes: 10 });
    assert_eq!(failure_of(&error), TransferFailure::TooLarge);
  }
}
