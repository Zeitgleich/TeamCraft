//! The files waiting to go up, as stored: queueing, retrying, cancelling and giving up.

use teamcraft_proto::{AttachmentId, Base64Bytes, ClientMessageId, ConversationId};

use crate::api::ServerApi;
use crate::client::Client;
use crate::client::attachments::OutgoingFile;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, MessageContent, Table};

use super::{
  FileRole, PendingFile, PendingUpload, TransferFailure, UploadPurpose, UploadRetry, UploadSource,
};

/// Unfinished uploads the user cancelled, to give up at the server (it frees their parts and they
/// stop counting against the unfinished uploads); kept until the server is reached.
pub(super) const ABANDONED_KEY: &str = "abandoned";

/// A file on this device to send ([`Client::queue_staged_file`]).
#[cfg(not(target_arch = "wasm32"))]
pub struct StagedFile {
  pub path: std::path::PathBuf,
  pub file_name: String,
  pub media_type: String,
  pub size_bytes: u64,
  /// The length of audio or video, for the player before it is downloaded.
  pub maybe_duration_ms: Option<u64>,
}

pub fn pending_upload(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: ClientMessageId,
) -> Result<Option<PendingUpload>, CoreError> {
  records::get_json(
    store,
    Table::PendingUploads,
    &records::outbox_key(conversation, message),
  )
}

pub fn save_pending_upload(store: &impl LocalStore, upload: &PendingUpload) -> Result<(), CoreError> {
  records::put_json(
    store,
    Table::PendingUploads,
    &records::outbox_key(upload.conversation_id, upload.client_message_id),
    upload,
  )
}

/// The user's "Retry" on a message whose files stopped: every stalled file is due again at once, with
/// a fresh count, and so is every file of a message that was not sent because none of them went up
/// (#2820). Returns whether the message's files decide what happens next.
pub fn retry_upload(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: ClientMessageId,
) -> Result<bool, CoreError> {
  let Some(mut upload) = pending_upload(store, conversation, message)? else {
    return Ok(false);
  };
  if records::is_send_failed(store, conversation, message)? {
    return retry_unsent_files(store, upload).map(|()| true);
  }
  let mut has_waiting = false;
  for file in &mut upload.files {
    // A draft's file that is up but not kept stalls the same way (`keep_held_files`).
    let is_waiting = file.maybe_done.is_none() || file.is_held;
    if is_waiting && file.maybe_failure.is_none() && file.retry.is_stalled() {
      file.retry = UploadRetry::default();
      has_waiting = true;
    }
  }
  if has_waiting {
    save_pending_upload(store, &upload)?;
  }
  Ok(has_waiting)
}

/// Puts the files of a message kept unsent, and the message, back in line. A file this device can't
/// read again stays failed; if that is all of them, the message does too.
fn retry_unsent_files(store: &impl LocalStore, mut upload: PendingUpload) -> Result<(), CoreError> {
  let mut has_retried = false;
  for file in &mut upload.files {
    // The core refuses a motion part over its own limit before it goes up, so it isn't tried again.
    let is_motion_over_limit =
      file.role == FileRole::Motion && file.maybe_failure == Some(TransferFailure::TooLarge);
    if file.maybe_done.is_none() && file.has_source() && !is_motion_over_limit {
      file.maybe_failure = None;
      file.retry = UploadRetry::default();
      has_retried = true;
    }
  }
  if !has_retried {
    return Ok(());
  }
  crate::store::write_group(store, || {
    save_pending_upload(store, &upload)?;
    records::retry_failed(store, upload.conversation_id, upload.client_message_id)
  })
}

/// The user's "Cancel" on a file still waiting to go up: the message goes out without it. A message
/// left with neither text nor files is dropped from the outbox. Returns whether a file was removed.
pub fn cancel_pending_file(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: ClientMessageId,
  index: usize,
) -> Result<bool, CoreError> {
  let Some(mut upload) = pending_upload(store, conversation, message)? else {
    return Ok(false);
  };
  if upload
    .files
    .get(index)
    .is_none_or(|file| file.maybe_done.is_some())
  {
    return Ok(false);
  }
  // A picture's motion part goes with it: it is nobody's file without the picture.
  let count = 1
    + usize::from(
      upload.files[index].role.is_attachment()
        && upload
          .files
          .get(index + 1)
          .is_some_and(|next| next.role == FileRole::Motion),
    );
  for file in upload.files.drain(index..index + count) {
    // A motion part that is up already is given up too: nothing will carry it. The server frees it
    // while it is unfinished or held for a draft; a completed one it keeps (and says so).
    let maybe_attachment = announced_attachment(&file).or_else(|| {
      file
        .maybe_done
        .as_ref()
        .map(|attachment| attachment.attachment_id)
    });
    if let Some(attachment) = maybe_attachment {
      queue_abandon(store, attachment)?;
    }
  }
  save_or_drop_upload(store, &upload)
}

/// Stops all files of an own message that is still going up (the one control of its upload): the
/// unfinished ones are given up on the server and the finished ones left out, so the message goes
/// out with its text only, or not at all when it has none. `false` when nothing of it is pending
/// any more (it went out meanwhile).
pub fn cancel_pending_upload(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: ClientMessageId,
) -> Result<bool, CoreError> {
  let Some(mut upload) = pending_upload(store, conversation, message)? else {
    return Ok(false);
  };
  for file in upload.files.drain(..) {
    if file.maybe_done.is_none()
      && let Some(attachment) = announced_attachment(&file)
    {
      queue_abandon(store, attachment)?;
    }
  }
  save_or_drop_upload(store, &upload)
}

/// Keeps a pending upload that lost files while something of its message is left; otherwise drops
/// the message, which nobody else has seen.
fn save_or_drop_upload(store: &impl LocalStore, upload: &PendingUpload) -> Result<bool, CoreError> {
  let (conversation, message) = (upload.conversation_id, upload.client_message_id);
  let has_text = store.message(conversation, message)?.is_some_and(
    |stored| matches!(&stored.content, MessageContent::Text { body, .. } if !body.trim().is_empty()),
  );
  if !upload.files.is_empty() || has_text {
    // Completed by the host's next upload step when the rest is up.
    save_pending_upload(store, upload)?;
    return Ok(true);
  }
  crate::store::write_group(store, || {
    let key = records::outbox_key(conversation, message);
    store.delete(Table::PendingUploads, &key)?;
    store.delete(Table::Outbox, &key)?;
    // Never sent: nobody else has it, so nothing of it is left in the conversation.
    store.delete_message(conversation, message)?;
    Ok::<_, CoreError>(())
  })?;
  Ok(true)
}

/// The attachment the server announced for a file that isn't up yet, if any.
pub(in crate::client) fn announced_attachment(file: &PendingFile) -> Option<AttachmentId> {
  file
    .maybe_parts
    .as_ref()
    .map(|parts| parts.attachment_id)
    .or_else(|| file.maybe_slot.as_ref().map(|slot| slot.attachment_id))
}

pub(in crate::client) fn queue_abandon(
  store: &impl LocalStore,
  attachment: AttachmentId,
) -> Result<(), CoreError> {
  let mut abandoned: Vec<AttachmentId> =
    records::get_json(store, Table::FileTransfers, ABANDONED_KEY)?.unwrap_or_default();
  if !abandoned.contains(&attachment) {
    abandoned.push(attachment);
    records::put_json(store, Table::FileTransfers, ABANDONED_KEY, &abandoned)?;
  }
  Ok(())
}

/// Files of a sent message that couldn't be uploaded (shown to the sender only).
pub fn failed_uploads(
  store: &impl LocalStore,
  conversation: ConversationId,
  message: ClientMessageId,
) -> Result<Vec<PendingFile>, CoreError> {
  let key = failed_key(&records::outbox_key(conversation, message));
  Ok(records::get_json(store, Table::FileTransfers, &key)?.unwrap_or_default())
}

/// The prefix of the keys of [`failed_uploads`] in `conversation`, each followed by the message's
/// client ID in hex.
pub fn failed_uploads_prefix(conversation: ConversationId) -> String {
  failed_key(&format!("{conversation}/"))
}

pub(super) fn failed_key(outbox_key: &str) -> String {
  format!("failed/{outbox_key}")
}

/// Whether every file is up or failed. A message's file held for a draft is up only once it is kept.
pub(super) fn is_finished(upload: &PendingUpload) -> bool {
  let is_message = upload.purpose.is_message();
  upload
    .files
    .iter()
    .all(|file| (file.maybe_done.is_some() && !(is_message && file.is_held)) || file.maybe_failure.is_some())
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Sends text with files: the message is stored at once and sent after its files are uploaded.
  pub async fn send_files(
    &mut self,
    conversation: ConversationId,
    maybe_thread: Option<teamcraft_proto::ThreadId>,
    body: &str,
    files: Vec<OutgoingFile>,
  ) -> Result<ClientMessageId, CoreError> {
    let content = MessageContent::text(body, Vec::new());
    let id = self.enqueue(conversation, maybe_thread, content)?;
    let pending = PendingUpload {
      conversation_id: conversation,
      client_message_id: id,
      files: files
        .into_iter()
        .map(|file| {
          let size_bytes = file.content.len() as u64;
          PendingFile::new(
            file.file_name,
            file.media_type,
            UploadSource::Bytes {
              bytes: Base64Bytes::new(file.content),
            },
            size_bytes,
          )
        })
        .collect(),
      purpose: UploadPurpose::Message,
    };
    save_pending_upload(&self.store, &pending)?;
    self.upload_pending().await?;
    self.flush_outbox().await?;
    Ok(id)
  }

  /// Queues text with a file on this device's disk (a headless client's large file: the recorder
  /// bot's call recording, #2273): the message is stored at once and sent after the file is
  /// uploaded by [`Self::upload_pending`], which reads it in parts and keeps retrying, also across
  /// restarts. A file in [`crate::client::ClientSettings::maybe_upload_staging_dir`] is deleted once its
  /// upload finished or failed for good. Nothing goes to the network here.
  #[cfg(not(target_arch = "wasm32"))]
  pub fn queue_staged_file(
    &mut self,
    conversation: ConversationId,
    body: &str,
    file: StagedFile,
  ) -> Result<ClientMessageId, CoreError> {
    let content = MessageContent::text(body, Vec::new());
    let id = self.enqueue(conversation, None, content)?;
    let pending = PendingUpload {
      conversation_id: conversation,
      client_message_id: id,
      files: vec![PendingFile {
        maybe_duration_ms: file.maybe_duration_ms,
        ..PendingFile::new(
          file.file_name,
          file.media_type,
          UploadSource::Path {
            path: file.path.to_string_lossy().into_owned(),
          },
          file.size_bytes,
        )
      }],
      purpose: UploadPurpose::Message,
    };
    save_pending_upload(&self.store, &pending)?;
    Ok(id)
  }
}
