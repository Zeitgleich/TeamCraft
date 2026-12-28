//! Uploading the waiting files, one blob at a time, and completing their message or draft.

use std::pin::Pin;

use teamcraft_proto::{
  AttachmentId, Base64Bytes, ClientMessageId, ConversationId, CreateAttachmentRequest, ErrorCode,
};

use crate::api::{ApiError, ServerApi};
use crate::client::Client;
use crate::client::direct_uploads::within_thumbnail_budget;
use crate::client::upload_parts::{PartOutcome, PartTarget, is_multipart};
use crate::error::CoreError;
use crate::records;
use crate::store::{AttachmentRef, LocalStore, MessageContent, Table};
use crate::transfers::TransferGuard;

use super::queue::{ABANDONED_KEY, failed_key, is_finished};
use super::sealing::{SealedFile, app_thumbnail, preview_picture, seal_file};
use super::{
  FileRole, PendingFile, PendingUpload, RetryCause, TransferFailure, UploadPurpose, UploadRetry, UploadSlot,
  UploadSource, announced_attachment, is_status, pending_upload, queue_abandon, save_pending_upload,
};

/// One file's encrypted bytes on their way to storage. The client prepares it
/// ([`Client::start_upload`]), the host drives the request beside its loop ([`Self::sent`]) so the
/// app stays responsive while a large file goes up, and the client completes it
/// ([`Client::finish_upload`]).
pub struct BlobUpload {
  conversation_id: ConversationId,
  client_message_id: ClientMessageId,
  target: UploadTarget,
  /// `None` when nothing goes to the storage (the parts of a file are only joined).
  maybe_request: Option<BlobRequest>,
  /// What storage answered once [`Self::sent`] resolved successfully: a part's `ETag`.
  maybe_etag: Option<String>,
  /// Lists the upload's progress until it is finished or dropped (kept across a file's parts).
  progress: TransferGuard,
}

/// What a [`BlobUpload`] sends.
pub(in crate::client) enum UploadTarget {
  /// A file in one blob, into its announced slot.
  Whole {
    slot: UploadSlot,
    attachment: Box<AttachmentRef>,
  },
  /// One part of a large file (or only the joining of its parts).
  Part(PartTarget),
}

/// Why the outbox keeps a message none of whose files went up (for the log and the store; the user
/// sees each file's own reason).
const NO_FILE_UPLOADED: &str = "none of the message's files could be uploaded";

/// A failed blob upload or completion while the server answers: a refusal (expired URL, a blob the
/// storage lost) drops the slot, so the next attempt announces a new one; server trouble (5xx, 429)
/// and a refused connection (CSP, proxy) keep it.
fn slot_failure(file: &mut PendingFile, error: ApiError) -> UploadError {
  let is_refused =
    matches!(&error, ApiError::Status { status, .. } if (400..500).contains(status) && *status != 429);
  if is_refused && !error.is_sign_in_required() {
    tracing::debug!(%error, "upload slot refused; the next attempt announces a new one");
    file.maybe_slot = None;
  }
  UploadError::Retry(CoreError::Api(error))
}

/// The request never got an answer: this device is offline, the server is out of reach, or a
/// captive portal or proxy answered instead.
fn is_unreachable(error: &ApiError) -> bool {
  error.is_unreachable()
}

/// What became of a finished blob upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadStep {
  /// The file is up and in its message.
  Uploaded,
  /// One part of a large file is up; the next follows on the next step.
  PartUploaded,
  /// It failed for good (shown on the message).
  Failed,
  /// The message was deleted or its upload retried meanwhile: nothing changed.
  Dropped,
}

impl BlobUpload {
  /// Resolves once storage answered. Polling may stop half way (a host's `select`) and resume on
  /// the next call; after it resolved, the upload goes to [`Client::finish_upload`].
  pub async fn sent(&mut self) -> Result<(), ApiError> {
    let answer = match &mut self.maybe_request {
      Some(request) => request.await,
      None => Ok(None),
    };
    self.maybe_request = None;
    // A part's ETag stays here for `finish_upload`; an error goes to the host, which hands it on.
    self.maybe_etag = answer?;
    Ok(())
  }
}

impl UploadTarget {
  /// Whether `file` is the one this upload sends: by its slot, or by the part that comes next.
  fn is_sending(&self, file: &PendingFile) -> bool {
    match self {
      Self::Whole { slot, .. } => file.maybe_slot.as_ref() == Some(slot),
      Self::Part(target) => file.maybe_parts.as_ref().is_some_and(|parts| {
        parts.attachment_id == target.attachment_id
          && target
            .maybe_part
            .as_ref()
            .is_none_or(|part| usize::from(part.part_number) == parts.etags.len() + 1)
      }),
    }
  }
}

/// A blob or part request beside the host's loop; a part answers with its `ETag`.
pub(in crate::client) type BlobRequest = Pin<Box<dyn Future<Output = Result<Option<String>, ApiError>>>>;

/// The first file of `upload` that is neither done nor failed and whose attempt is due.
fn next_due_file(upload: &PendingUpload, now_ms: i64) -> Option<usize> {
  upload
    .files
    .iter()
    .position(|file| file.maybe_done.is_none() && file.maybe_failure.is_none() && file.retry.is_due(now_ms))
}

/// What became of a pending upload when its files were checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UploadEnd {
  /// Files are still going up.
  Unfinished,
  /// Its message (or draft) has the files that went up.
  Completed,
  /// No file went up and the message has nothing else: it waits, unsent, for the user.
  KeptUnsent,
}

pub(in crate::client) enum UploadError {
  /// The server can't be reached: keep the file pending, without counting an attempt.
  Offline(CoreError),
  /// The upload itself failed (refused blob, lost slot, 409): try again after a backoff.
  Retry(CoreError),
  Failed(TransferFailure),
}

/// The message's files from its finished uploads: each picture with the motion part listed right
/// after it, when that went up too (issue #2181). A motion part whose picture failed is dropped.
/// Their thumbnails together stay within the message's budget (`within_thumbnail_budget`).
fn finished_attachments(files: &[PendingFile]) -> Vec<AttachmentRef> {
  let mut attachments: Vec<AttachmentRef> = Vec::with_capacity(files.len());
  let mut is_last_sent = false;
  for file in files {
    match file.role {
      FileRole::Attachment => {
        is_last_sent = false;
        if let Some(done) = &file.maybe_done {
          attachments.push(done.clone());
          is_last_sent = true;
        }
      },
      FileRole::Motion => {
        if let (true, Some(done), Some(picture)) = (is_last_sent, &file.maybe_done, attachments.last_mut()) {
          picture.maybe_motion = Some(Box::new(done.clone()));
        }
        is_last_sent = false;
      },
    }
  }
  within_thumbnail_budget(attachments)
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Uploads what's pending, file by file; finished messages are completed and become sendable.
  /// Stops at the first network error (the rest resumes next time). A file that failed waits with
  /// exponential backoff, and after [`UploadRetrySettings::max_attempts`] for the user's retry
  /// ([`retry_upload`]). Returns how many files went up.
  ///
  /// Holds the client for the whole upload; a host loop that must stay responsive drives
  /// [`Self::start_upload`] and [`Self::finish_upload`] itself.
  pub async fn upload_pending(&mut self) -> Result<usize, CoreError> {
    let mut uploaded = 0;
    while let Some(mut upload) = self.start_upload().await? {
      let sent = upload.sent().await;
      if self.finish_upload(upload, sent).await? == UploadStep::Uploaded {
        uploaded += 1;
      }
    }
    Ok(uploaded)
  }

  /// Whether the file `upload` sends still waits for it: not cancelled, its message not deleted or
  /// retried meanwhile. A host drops an upload that isn't, which stops it.
  pub fn is_upload_current(&self, upload: &BlobUpload) -> bool {
    self.current_file(upload).ok().flatten().is_some()
  }

  /// The pending upload `upload` belongs to and the index of its file, found by the upload slot or
  /// the part it sends (a cancelled file before it moves the index).
  fn current_file(&self, upload: &BlobUpload) -> Result<Option<(PendingUpload, usize)>, CoreError> {
    let Some(pending) = pending_upload(&self.store, upload.conversation_id, upload.client_message_id)? else {
      return Ok(None);
    };
    let maybe_index = pending.files.iter().position(|file| {
      file.maybe_done.is_none() && file.maybe_failure.is_none() && upload.target.is_sending(file)
    });
    Ok(maybe_index.map(|index| (pending, index)))
  }

  /// Prepares the next file that is due: encrypts it, keeps its thumbnail and size for the pending
  /// message, and announces it if it has no upload slot yet. `Ok(None)`: nothing is due. A file
  /// that can never go up is marked failed on the way; a network error stops the search (the rest
  /// resumes next time).
  pub async fn start_upload(&mut self) -> Result<Option<BlobUpload>, CoreError> {
    self.abandon_cancelled_uploads().await;
    let pending: Vec<PendingUpload> = records::list_json(&self.store, Table::PendingUploads)?;
    let can_hold_drafts = self.draft_file_retention_days().is_some();
    'uploads: for mut upload in pending {
      match upload.purpose {
        // Goes up with its message, when it is sent; the composer shows its thumbnail meanwhile.
        UploadPurpose::Draft { is_local: true, .. } => {
          self.preview_waiting_draft_file(&mut upload).await?;
          continue;
        },
        UploadPurpose::Draft { .. } if !can_hold_drafts => continue,
        UploadPurpose::Draft { .. } => upload.files.iter_mut().for_each(|file| file.is_held = true),
        UploadPurpose::Message => self.keep_held_files(&mut upload).await?,
      }
      while let Some(index) = next_due_file(&upload, self.now_ms()) {
        let started = self
          .start_file(upload.conversation_id, &mut upload.files[index])
          .await;
        // A draft's file removed while it was being prepared stays removed (#1220).
        if self.is_removed_draft_upload(&upload)? {
          continue 'uploads;
        }
        match started {
          Ok((target, maybe_request, progress)) => {
            save_pending_upload(&self.store, &upload)?;
            return Ok(Some(BlobUpload {
              conversation_id: upload.conversation_id,
              client_message_id: upload.client_message_id,
              target,
              maybe_request,
              maybe_etag: None,
              progress,
            }));
          },
          Err(error) => self.record_upload_error(&mut upload, index, error)?,
        }
      }
      if self.complete_upload(&upload)? == UploadEnd::Completed {
        self.remove_staged_copies(&upload);
      }
    }
    // Nothing goes up: a progress entry kept from a part is not shown any longer.
    self.held_upload_progress = None;
    self.sweep_picked_files().await;
    Ok(None)
  }

  /// Completes a blob upload the host drove: confirms it with the server and puts the file into its
  /// message, which the outbox sends once all its files are up. A message deleted or retried
  /// meanwhile keeps its own state; the result is dropped then.
  pub async fn finish_upload(
    &mut self,
    upload: BlobUpload,
    sent: Result<(), ApiError>,
  ) -> Result<UploadStep, CoreError> {
    let Some((mut pending, index)) = self.current_file(&upload)? else {
      tracing::debug!(conversation_id = %upload.conversation_id, "upload finished for a file that is gone");
      return Ok(UploadStep::Dropped);
    };
    let BlobUpload {
      target,
      maybe_etag,
      progress,
      ..
    } = upload;
    let finished = match target {
      UploadTarget::Whole { slot, attachment } => self
        .confirm_blob(&slot, sent, &mut pending.files[index])
        .await
        .map(|()| PartOutcome::Uploaded(*attachment)),
      UploadTarget::Part(target) => {
        // A stored part's ETag was kept by `BlobUpload::sent`.
        let answer = sent.map(|()| maybe_etag);
        self.held_upload_progress = Some(progress);
        self.finish_part(target, answer, &mut pending.files[index]).await
      },
    };
    let confirmed = match finished {
      Ok(PartOutcome::Uploaded(attachment)) => {
        let file = &mut pending.files[index];
        file.maybe_done = Some(attachment);
        file.maybe_slot = None;
        file.maybe_parts = None;
        file.retry = UploadRetry::default();
        self.held_upload_progress = None;
        UploadStep::Uploaded
      },
      Ok(PartOutcome::Stored) => {
        // A part got through: the backoff starts over for the next one.
        pending.files[index].retry = UploadRetry::default();
        UploadStep::PartUploaded
      },
      Err(error) => {
        self.record_upload_error(&mut pending, index, error)?;
        UploadStep::Failed
      },
    };
    // A draft's file removed while its blob was confirmed stays removed (#1220).
    if self.is_removed_draft_upload(&pending)? {
      return Ok(UploadStep::Dropped);
    }
    save_pending_upload(&self.store, &pending)?;
    if self.complete_upload(&pending)? == UploadEnd::Completed {
      self.remove_staged_copies(&pending);
    }
    Ok(confirmed)
  }

  /// Starts the file's next upload step: a large file's next part, any other file whole.
  pub(in crate::client) async fn start_file(
    &mut self,
    conversation: ConversationId,
    file: &mut PendingFile,
  ) -> Result<(UploadTarget, Option<BlobRequest>, TransferGuard), UploadError> {
    if self.is_too_large(file.size_bytes) {
      return Err(UploadError::Failed(TransferFailure::TooLarge));
    }
    if is_multipart(file.size_bytes)
      && let Some(started) = self.start_part(conversation, file).await?
    {
      let maybe_request = started
        .request
        .map(|request| -> BlobRequest { Box::pin(async move { request.await.map(Some) }) });
      return Ok((
        UploadTarget::Part(started.target),
        maybe_request,
        started.progress,
      ));
    }
    let (attachment, request, progress) = self.prepare_blob(conversation, file).await?;
    let Some(slot) = file.maybe_slot.clone() else {
      // Invariant: `prepare_blob` leaves the slot it uploads into on the file.
      return Err(UploadError::Failed(TransferFailure::LocalFile));
    };
    Ok((
      UploadTarget::Whole {
        slot,
        attachment: Box::new(attachment),
      },
      Some(request),
      progress,
    ))
  }

  /// Encrypts one file and starts its upload into its slot, announcing one first if it has none.
  /// Keeps the thumbnail and the picture's size on the file for the pending message.
  async fn prepare_blob(
    &self,
    conversation: ConversationId,
    file: &mut PendingFile,
  ) -> Result<(AttachmentRef, BlobRequest, TransferGuard), UploadError> {
    let _step = crate::timing::step("file_encrypt");
    let SealedFile {
      content_len,
      maybe_made,
      maybe_dimensions,
      encrypted,
    } = seal_file(
      file,
      self.settings.makes_thumbnails && app_thumbnail(file).is_none(),
    )
    .await
    .map_err(|()| UploadError::Failed(TransferFailure::LocalFile))?;
    let maybe_thumbnail = maybe_made.or_else(|| app_thumbnail(file).map(<[u8]>::to_vec));
    if file.maybe_thumbnail.is_none() {
      file.maybe_thumbnail = maybe_thumbnail.clone().map(Base64Bytes::new);
    }
    file.maybe_dimensions = file.maybe_dimensions.or(maybe_dimensions);
    let size_bytes = encrypted.ciphertext.len() as u64;
    let slot = match file.maybe_slot.take() {
      // A URL that expired while the file waited out an outage would only cost one more round.
      Some(slot) if slot.size_bytes == size_bytes && !slot.has_expired(self.now_ms()) => slot,
      _ => {
        self
          .announce_upload(conversation, size_bytes, file.is_held)
          .await?
      },
    };
    let progress = self.transfers.start(slot.attachment_id, size_bytes);
    let blob = self
      .api
      .put_blob_detached(&slot.upload_url, encrypted.ciphertext, progress.counter());
    let request: BlobRequest = Box::pin(async move { blob.await.map(|()| None) });
    file.maybe_slot = Some(slot.clone());
    let attachment = AttachmentRef {
      attachment_id: slot.attachment_id,
      key: Base64Bytes::new(encrypted.key.as_key().expose_secret().to_vec()),
      ciphertext_sha256: Base64Bytes::new(encrypted.ciphertext_sha256.to_vec()),
      file_name: file.file_name.clone(),
      media_type: file.media_type.clone(),
      size_bytes: content_len,
      maybe_thumbnail: maybe_thumbnail.map(Base64Bytes::new),
      maybe_dimensions,
      maybe_duration_ms: file.maybe_duration_ms,
      maybe_waveform: file.maybe_waveform.clone(),
      maybe_motion: None,
    };
    Ok((attachment, request, progress))
  }

  /// Completes the slot after its blob upload. A storage refusal (expired URL) or an upload that
  /// went missing drops the slot, so the next attempt announces a fresh one.
  pub(in crate::client) async fn confirm_blob(
    &self,
    slot: &UploadSlot,
    sent: Result<(), ApiError>,
    file: &mut PendingFile,
  ) -> Result<(), UploadError> {
    if let Err(error) = sent {
      // Was it the storage or the whole network? Completing the slot tells: it succeeds if the
      // blob arrived after all, fails with "not uploaded" if the server is there, and doesn't reach
      // it when this device is offline.
      match self.api.complete_attachment(slot.attachment_id).await {
        Ok(_) => {},
        Err(probe) if is_unreachable(&probe) => return Err(UploadError::Offline(CoreError::Api(error))),
        // The server says its storage is down and when to come back: its answer decides the wait
        // (#749), and the slot stays for that retry.
        Err(probe) if probe.retry_after().is_some() => return Err(slot_failure(file, probe)),
        Err(_) => return Err(slot_failure(file, error)),
      }
    } else if let Err(error) = self.api.complete_attachment(slot.attachment_id).await {
      if is_unreachable(&error) {
        return Err(UploadError::Offline(CoreError::Api(error)));
      }
      return Err(slot_failure(file, error));
    }
    Ok(())
  }

  /// Records why a file didn't go up: a network error is saved and returned (the search stops), a
  /// file that can never go up is marked failed.
  fn record_upload_error(
    &self,
    upload: &mut PendingUpload,
    index: usize,
    error: UploadError,
  ) -> Result<(), CoreError> {
    match error {
      UploadError::Offline(error) => {
        // Like the outbox: nothing counts while the server can't be reached at all.
        save_pending_upload(&self.store, upload)?;
        Err(error)
      },
      UploadError::Retry(error) => {
        // An expired access token is the app's to renew; it isn't the file's failure.
        if !error.is_sign_in_required() {
          let now = self.now_ms();
          let maybe_server_wait = crate::retry::server_wait(&error);
          upload.files[index].retry.record_failure_after(
            now,
            &self.settings.upload_retry,
            RetryCause::of(&error),
            maybe_server_wait,
          );
        }
        save_pending_upload(&self.store, upload)?;
        Err(error)
      },
      UploadError::Failed(reason) => {
        upload.files[index].maybe_failure = Some(reason);
        save_pending_upload(&self.store, upload)
      },
    }
  }

  /// Announces an upload. Only a server out of reach is "offline" (retried on every tick without
  /// counting, like the outbox). Server trouble (5xx, 429) and too many unfinished uploads (409,
  /// cleared as the server sweeps expired ones) count as failed attempts: backoff, then a visible
  /// stall with "Try again". Only a file the server can never take fails for good.
  async fn announce_upload(
    &self,
    conversation: ConversationId,
    size_bytes: u64,
    is_draft: bool,
  ) -> Result<UploadSlot, UploadError> {
    let request = CreateAttachmentRequest {
      conversation_id: conversation,
      size_bytes,
      is_draft,
    };
    match self.api.create_attachment(&request).await {
      Ok(created) => Ok(UploadSlot {
        attachment_id: created.id,
        upload_url: created.upload_url,
        size_bytes,
        maybe_expires_at_ms: Some(created.expires_at.0),
      }),
      Err(error) if is_unreachable(&error) => Err(UploadError::Offline(CoreError::Api(error))),
      Err(error) if error.error_code() == Some(&ErrorCode::PayloadTooLarge) || is_status(&error, 413) => {
        Err(UploadError::Failed(TransferFailure::TooLarge))
      },
      Err(error) => Err(UploadError::Retry(CoreError::Api(error))),
    }
  }

  /// Makes the thumbnail and reads the size of a picture that waits on this device for its send
  /// (#1585), so the composer shows it, also after a restart. Nothing is announced or uploaded. A
  /// file that isn't a picture the core reads keeps waiting as it is.
  async fn preview_waiting_draft_file(&mut self, upload: &mut PendingUpload) -> Result<(), CoreError> {
    let Some(file) = upload.files.first_mut() else {
      return Ok(());
    };
    if !crate::thumbnail::is_image(&file.media_type)
      || !self.settings.makes_thumbnails
      || file.maybe_thumbnail.is_some()
      || !self.previewed_draft_files.insert(upload.client_message_id)
    {
      return Ok(());
    }
    let Some(preview) = preview_picture(file).await else {
      return Ok(());
    };
    file.maybe_dimensions = file.maybe_dimensions.or(Some(preview.dimensions));
    file.maybe_thumbnail = preview.maybe_thumbnail.map(Base64Bytes::new);
    // Removed or sent while the thumbnail was made: not brought back.
    if pending_upload(&self.store, upload.conversation_id, upload.client_message_id)?.is_some() {
      save_pending_upload(&self.store, upload)?;
    }
    Ok(())
  }

  /// Whether `upload` is a draft's file the user removed meanwhile (its record is gone). What the
  /// server announced for it in the meantime is given up.
  fn is_removed_draft_upload(&self, upload: &PendingUpload) -> Result<bool, CoreError> {
    if upload.purpose.is_message()
      || pending_upload(&self.store, upload.conversation_id, upload.client_message_id)?.is_some()
    {
      return Ok(false);
    }
    for attachment in upload
      .files
      .iter()
      .filter_map(crate::client::draft_files::file_attachment)
    {
      queue_abandon(&self.store, attachment)?;
    }
    Ok(true)
  }

  /// Keeps the drafts' files of a message at the server before it goes out (#1220), so they aren't
  /// deleted with the draft later. A file the server no longer has (removed from the draft on
  /// another device, or not sent in time) fails, and the message goes without it. Any other refusal
  /// backs off on that file like a failed upload, so one message never holds up the others; only a
  /// server out of reach (or a sign-in to renew) stops the round.
  async fn keep_held_files(&mut self, upload: &mut PendingUpload) -> Result<(), CoreError> {
    let now = self.now_ms();
    let mut is_changed = false;
    let mut outcome = Ok(());
    for file in upload
      .files
      .iter_mut()
      .filter(|file| file.is_held && file.maybe_failure.is_none() && file.retry.is_due(now))
    {
      let Some(attachment) = file.maybe_done.as_ref().map(|done| done.attachment_id) else {
        continue;
      };
      match self.api.keep_attachment(attachment).await {
        Ok(()) => {
          file.is_held = false;
          file.retry = UploadRetry::default();
        },
        Err(error) if is_status(&error, 404) => {
          file.is_held = false;
          file.maybe_done = None;
          file.maybe_failure = Some(TransferFailure::Missing);
        },
        Err(error) if is_unreachable(&error) || error.is_sign_in_required() => {
          outcome = Err(CoreError::Api(error));
          break;
        },
        Err(error) => {
          let error = CoreError::Api(error);
          tracing::debug!(%error, "a draft's file was not kept; tried again later");
          let maybe_server_wait = crate::retry::server_wait(&error);
          file.retry.record_failure_after(
            now,
            &self.settings.upload_retry,
            RetryCause::of(&error),
            maybe_server_wait,
          );
        },
      }
      is_changed = true;
    }
    if is_changed {
      save_pending_upload(&self.store, upload)?;
    }
    outcome
  }

  /// Gives up the uploads the user cancelled at the server; what doesn't get through (offline) is
  /// tried on the next upload step.
  async fn abandon_cancelled_uploads(&mut self) {
    let Ok(Some(abandoned)) =
      records::get_json::<Vec<AttachmentId>>(&self.store, Table::FileTransfers, ABANDONED_KEY)
    else {
      return;
    };
    let mut left = Vec::new();
    for attachment in abandoned {
      match self.api.abandon_attachment(attachment).await {
        Err(error) if error.is_unreachable() => left.push(attachment),
        // A completed one stays (409); any other refusal won't change by asking again.
        Err(error) => tracing::debug!(%error, "a cancelled upload was not given up"),
        Ok(()) => {},
      }
    }
    let saved = if left.is_empty() {
      self
        .store
        .delete(Table::FileTransfers, ABANDONED_KEY)
        .map_err(CoreError::from)
    } else {
      records::put_json(&self.store, Table::FileTransfers, ABANDONED_KEY, &left)
    };
    if let Err(error) = saved {
      tracing::warn!(%error, "the cancelled uploads could not be saved");
    }
  }

  /// Puts the uploaded files into the waiting message, which the outbox then sends. The files that
  /// failed stay with the sender's message ([`failed_uploads`]). A message that would go out with
  /// nothing in it is not sent (#2820): it stays in the outbox as failed, with its files.
  fn complete_upload(&mut self, upload: &PendingUpload) -> Result<UploadEnd, CoreError> {
    if !is_finished(upload) {
      return Ok(UploadEnd::Unfinished);
    }
    if let UploadPurpose::Draft {
      maybe_thread,
      added_at_ms,
      ..
    } = upload.purpose
    {
      self.complete_draft_file(upload, maybe_thread, added_at_ms)?;
      return Ok(UploadEnd::Completed);
    }
    let key = records::outbox_key(upload.conversation_id, upload.client_message_id);
    if let Some(mut stored) = self
      .store
      .message(upload.conversation_id, upload.client_message_id)?
      && let MessageContent::Text { meta, .. } = &mut stored.content
    {
      meta.attachments = finished_attachments(&upload.files);
      if stored.content.is_blank() && self.keep_unsent(upload)? {
        return Ok(UploadEnd::KeptUnsent);
      }
      self.store.upsert_message(&stored)?;
    }
    let failed: Vec<PendingFile> = upload
      .files
      .iter()
      .filter(|file| file.maybe_failure.is_some())
      .map(|file| PendingFile {
        // The bytes and the upload's key aren't needed any more, only the name and the reason.
        source: UploadSource::Bytes {
          bytes: Base64Bytes::new(Vec::new()),
        },
        maybe_parts: None,
        ..file.clone()
      })
      .collect();
    if !failed.is_empty() {
      records::put_json(&self.store, Table::FileTransfers, &failed_key(&key), &failed)?;
    }
    for attachment in upload
      .files
      .iter()
      .filter(|file| file.maybe_failure.is_some())
      .filter_map(announced_attachment)
    {
      queue_abandon(&self.store, attachment)?;
    }
    self.store.delete(Table::PendingUploads, &key)?;
    Ok(UploadEnd::Completed)
  }

  /// Marks the message of `upload` as not sent because none of its files went up, and keeps the
  /// files for the user's "Try again" ([`retry_upload`]) or "Delete" ([`records::discard_failed`]).
  /// What the server announced for them is given up: a retry starts over. `false` when the message
  /// has no files or isn't in the outbox, so there is nothing to keep.
  fn keep_unsent(&self, upload: &PendingUpload) -> Result<bool, CoreError> {
    let key = records::outbox_key(upload.conversation_id, upload.client_message_id);
    let Some(mut entry) = records::get_json::<records::OutboxEntry>(&self.store, Table::Outbox, &key)? else {
      return Ok(false);
    };
    if upload.files.is_empty() {
      return Ok(false);
    }
    // Every upload step comes by here again while the message waits for the user.
    if entry.maybe_last_error.is_some() {
      return Ok(true);
    }
    tracing::warn!(conversation_id = %upload.conversation_id, "no file of a message could be uploaded; not sent");
    let mut kept = upload.clone();
    entry.maybe_last_error = Some(NO_FILE_UPLOADED.to_owned());
    crate::store::write_group(&self.store, || {
      for file in &mut kept.files {
        // Also a motion part that is up already: its picture isn't.
        if let Some(attachment) = crate::client::draft_files::file_attachment(file) {
          queue_abandon(&self.store, attachment)?;
        }
        file.maybe_done = None;
        file.maybe_slot = None;
        file.maybe_parts = None;
      }
      save_pending_upload(&self.store, &kept)?;
      records::put_json(&self.store, Table::Outbox, &key, &entry)
    })?;
    Ok(true)
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::super::cancel_pending_file;
  use super::*;

  mod motion_parts {
    #![allow(clippy::unwrap_used)]

    use teamcraft_proto::Id;

    use super::*;

    #[test]
    fn a_finished_motion_goes_into_the_picture_before_it() {
      let files = [
        done(1, "a.jpg", FileRole::Attachment),
        done(2, "a.mp4", FileRole::Motion),
        done(3, "b.txt", FileRole::Attachment),
      ];
      let attachments = finished_attachments(&files);
      assert_eq!(names(&attachments), ["a.jpg", "b.txt"]);
      let motion = attachments[0].maybe_motion.as_deref().expect("the motion");
      assert_eq!(motion.file_name, "a.mp4");
      assert_eq!(attachments[1].maybe_motion, None);
    }

    #[test]
    fn an_album_keeps_its_thumbnails_within_the_message_budget() {
      // 22 photos with large thumbnails would be over the server's message limit (#2526).
      let files: Vec<PendingFile> = (1..=22)
        .map(|index| {
          let mut file = done(index, "photo.jpg", FileRole::Attachment);
          if let Some(attachment) = file.maybe_done.as_mut() {
            attachment.maybe_thumbnail = Some(Base64Bytes::new(vec![0; 90 * 1024]));
          }
          file
        })
        .collect();
      let attachments = finished_attachments(&files);
      assert_eq!(attachments.len(), 22, "every file goes along");
      let kept: usize = attachments
        .iter()
        .filter_map(|attachment| attachment.maybe_thumbnail.as_ref())
        .map(|thumbnail| thumbnail.as_slice().len())
        .sum();
      assert!(kept <= crate::client::direct_uploads::MAX_MESSAGE_THUMBNAIL_BYTES);
      assert!(
        attachments[..4]
          .iter()
          .all(|attachment| attachment.maybe_thumbnail.is_some()),
        "the album's tiles keep theirs"
      );
    }

    #[test]
    fn a_failed_motion_leaves_the_picture_still() {
      let mut motion = done(2, "a.mp4", FileRole::Motion);
      motion.maybe_done = None;
      motion.maybe_failure = Some(TransferFailure::TooLarge);
      let attachments = finished_attachments(&[done(1, "a.jpg", FileRole::Attachment), motion]);
      assert_eq!(names(&attachments), ["a.jpg"]);
      assert_eq!(attachments[0].maybe_motion, None);
    }

    #[test]
    fn a_motion_whose_picture_failed_goes_nowhere() {
      let mut picture = done(1, "a.jpg", FileRole::Attachment);
      picture.maybe_done = None;
      picture.maybe_failure = Some(TransferFailure::LocalFile);
      let files = [
        picture,
        done(2, "a.mp4", FileRole::Motion),
        done(3, "b.jpg", FileRole::Attachment),
      ];
      let attachments = finished_attachments(&files);
      assert_eq!(names(&attachments), ["b.jpg"]);
      assert_eq!(attachments[0].maybe_motion, None, "never the next picture's");
    }

    #[test]
    fn cancelling_a_picture_gives_up_its_motion_also_when_that_is_up() {
      let store = crate::store::MemoryStore::new();
      let conversation = ConversationId::from_snowflake(teamcraft_proto::Snowflake::new(7).unwrap());
      let message = ClientMessageId::from_hex("0123456789abcdef0123456789abcdef").unwrap();
      let mut picture = done(1, "a.jpg", FileRole::Attachment);
      picture.maybe_done = None;
      picture.maybe_slot = Some(UploadSlot {
        attachment_id: AttachmentId::from_snowflake(teamcraft_proto::Snowflake::new(1).unwrap()),
        upload_url: "https://storage.example.com/1".into(),
        size_bytes: 10,
        maybe_expires_at_ms: None,
      });
      let upload = PendingUpload {
        conversation_id: conversation,
        client_message_id: message,
        files: vec![
          picture,
          done(2, "a.mp4", FileRole::Motion),
          done(3, "b.txt", FileRole::Attachment),
        ],
        purpose: UploadPurpose::Message,
      };
      save_pending_upload(&store, &upload).unwrap();

      assert!(cancel_pending_file(&store, conversation, message, 0).unwrap());

      let abandoned: Vec<AttachmentId> = records::get_json(&store, Table::FileTransfers, ABANDONED_KEY)
        .unwrap()
        .unwrap();
      let raw: Vec<i64> = abandoned.iter().map(|id| id.snowflake().get()).collect();
      assert_eq!(raw, [1, 2], "the picture's slot and its finished motion");
      let left = pending_upload(&store, conversation, message).unwrap().unwrap();
      assert_eq!(left.files.len(), 1);
      assert_eq!(left.files[0].file_name, "b.txt");
    }

    #[test]
    fn the_role_is_stored_only_for_a_motion() {
      let picture = serde_json::to_value(done(1, "a.jpg", FileRole::Attachment)).unwrap();
      assert!(
        picture.get("role").is_none(),
        "pending files stored before keep reading"
      );
      let motion = serde_json::to_value(done(2, "a.mp4", FileRole::Motion)).unwrap();
      assert_eq!(motion["role"], "motion");
    }

    fn done(id: i64, name: &str, role: FileRole) -> PendingFile {
      let reference = AttachmentRef {
        attachment_id: AttachmentId::from_snowflake(teamcraft_proto::Snowflake::new(id).unwrap()),
        key: Base64Bytes::new(vec![1; 32]),
        ciphertext_sha256: Base64Bytes::new(vec![2; 32]),
        file_name: name.into(),
        media_type: "application/octet-stream".into(),
        size_bytes: 10,
        maybe_thumbnail: None,
        maybe_dimensions: None,
        maybe_duration_ms: None,
        maybe_waveform: None,
        maybe_motion: None,
      };
      let media_type = reference.media_type.clone();
      PendingFile {
        maybe_done: Some(reference),
        role,
        ..PendingFile::new(
          name.into(),
          media_type,
          UploadSource::Bytes {
            bytes: Base64Bytes::new(Vec::new()),
          },
          10,
        )
      }
    }

    fn names(attachments: &[AttachmentRef]) -> Vec<&str> {
      attachments.iter().map(|file| file.file_name.as_str()).collect()
    }
  }
}
