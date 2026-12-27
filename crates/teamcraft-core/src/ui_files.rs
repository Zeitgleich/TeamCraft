//! Files in the UI adapter: attachments of messages, uploads, downloads and share links.

#[cfg(not(target_arch = "wasm32"))]
use teamcraft_client_api::actions::{DownloadControl, DownloadEntry, DownloadState};
use teamcraft_client_api::actions::{
  FileFailure, FileInfo, FileSource, FileTransfer, MediaAnchor, MediaPage, MotionInfo, OutgoingFile,
  OutgoingMotion, PixelSize, ShareLink, ShareLinkOptions,
};
use teamcraft_client_api::files_query::FilesPage;
use teamcraft_client_api::model::{ConversationId, MessageId, ThreadId, UserId};
use teamcraft_client_api::voice::Waveform;
use teamcraft_proto::{AttachmentId, Base64Bytes, ClientMessageId};

#[cfg(not(target_arch = "wasm32"))]
use crate::client::disk_downloads::{DownloadRecord, DownloadStatus, download_records};
use crate::client::draft_files::note_sent_draft_file;
use crate::client::files::{
  FileRole, PendingFile, PendingUpload, RetryCause, TransferFailure, TransferState, UploadPurpose,
  UploadRetry, UploadSource, attachments_of, cancel_pending_file, cancel_pending_upload, failed_uploads,
  failed_uploads_prefix, find_file, pending_upload, save_pending_upload, share_links, transfer_state,
};
use crate::error::CoreError;
use crate::imported::Authorship;
use crate::records;
use crate::store::{
  Attached, AttachedRange, AttachmentRef, ImageDimensions, LocalStore, MessageMeta, MessageSlot,
  StoredMessage, Table,
};
use crate::thumbnail_shelf;
use crate::transfers::Transfers;
use crate::ui_backend::{CoreChatBackend, CoreCommand, RedactedText, imported_author_view, ui_message_id};
use crate::ui_draft_files::TakenDraftFile;

impl<S: LocalStore> CoreChatBackend<S> {
  /// Files attached to a message, with where their bytes are; `maybe_importer` is
  /// [`Self::importer`], read once by callers that go through many messages.
  pub(crate) fn files_of(&self, stored: &StoredMessage, maybe_importer: Option<UserId>) -> Vec<FileInfo> {
    let message = ui_message_id(stored);
    let conversation = stored.conversation_id;
    // The author and time the message list shows, the original ones of an imported message.
    let authorship = Authorship::of(stored, maybe_importer);
    let (maybe_sender, maybe_sent_at) = (authorship.maybe_account(), Some(authorship.sent_at_ms));
    let maybe_imported_author = authorship
      .maybe_origin
      .map(|origin| imported_author_view(&origin.author));
    if let Some(upload) = self.read(pending_upload(
      self.store_ref(),
      conversation,
      stored.client_message_id,
    )) {
      return upload
        .files
        .iter()
        .enumerate()
        // A picture's motion part goes up beside it but is no file of the message (issue #2181).
        .filter(|(_, file)| file.role.is_attachment())
        .map(|(index, file)| FileInfo {
          conversation,
          message,
          file_id: format!("pending-{index}"),
          file_name: file.file_name.clone(),
          media_type: file.media_type.clone(),
          size_bytes: file.size_bytes,
          maybe_thumbnail: file
            .maybe_thumbnail
            .as_ref()
            .map(|thumbnail| thumbnail_shelf::shelve(thumbnail.as_slice())),
          transfer: self.upload_transfer(file),
          maybe_sender,
          maybe_sent_at,
          maybe_imported_author: maybe_imported_author.clone(),
          maybe_dimensions: file.maybe_dimensions.map(|size| PixelSize {
            width: size.width,
            height: size.height,
          }),
          maybe_duration_ms: file.maybe_duration_ms,
          maybe_waveform: waveform_view(file.maybe_waveform.as_ref()),
          maybe_content_sha256: None,
          maybe_motion: None,
        })
        .collect();
    }
    let failed = self
      .read(failed_uploads(
        self.store_ref(),
        conversation,
        stored.client_message_id,
      ))
      .into_iter()
      .enumerate()
      .map(|(index, file)| FileInfo {
        conversation,
        message,
        file_id: format!("failed-{index}"),
        file_name: file.file_name,
        media_type: file.media_type,
        size_bytes: file.size_bytes,
        maybe_thumbnail: None,
        transfer: self.upload_failed(
          file.size_bytes,
          file.role,
          file.maybe_failure.unwrap_or(TransferFailure::Network),
        ),
        maybe_sender,
        maybe_sent_at,
        maybe_imported_author: maybe_imported_author.clone(),
        maybe_dimensions: None,
        maybe_duration_ms: file.maybe_duration_ms,
        maybe_waveform: waveform_view(file.maybe_waveform.as_ref()),
        maybe_content_sha256: None,
        maybe_motion: None,
      });
    attachments_of(&stored.content)
      .into_iter()
      .map(|attachment| FileInfo {
        conversation,
        message,
        file_id: attachment.attachment_id.to_string(),
        file_name: attachment.file_name.clone(),
        media_type: attachment.media_type.clone(),
        size_bytes: attachment.size_bytes,
        maybe_thumbnail: attachment
          .maybe_thumbnail
          .as_ref()
          .map(|thumbnail| thumbnail_shelf::shelve(thumbnail.as_slice())),
        transfer: self.download_view(attachment.attachment_id, attachment.size_bytes),
        maybe_sender,
        maybe_sent_at,
        maybe_imported_author: maybe_imported_author.clone(),
        maybe_dimensions: attachment.maybe_dimensions.map(|size| PixelSize {
          width: size.width,
          height: size.height,
        }),
        maybe_duration_ms: attachment.maybe_duration_ms,
        maybe_waveform: waveform_view(attachment.maybe_waveform.as_ref()),
        maybe_content_sha256: <&[u8; 32]>::try_from(attachment.ciphertext_sha256.as_slice())
          .ok()
          .map(teamcraft_client_api::media::to_hex),
        maybe_motion: attachment.motion().map(|motion| self.motion_view(motion)),
      })
      .chain(failed)
      .collect()
  }

  /// The names of the files of an own message without text that aren't in it (yet): still going up,
  /// or failed. `None` if there are none.
  pub(crate) fn own_upload_names(&self, stored: &StoredMessage) -> Option<String> {
    let (conversation, message) = (stored.conversation_id, stored.client_message_id);
    let files = match self.read(pending_upload(self.store_ref(), conversation, message)) {
      Some(upload) => upload.files,
      None => self.read(failed_uploads(self.store_ref(), conversation, message)),
    };
    let names: Vec<String> = files
      .into_iter()
      .filter(|file| file.role.is_attachment())
      .map(|file| file.file_name)
      .collect();
    (!names.is_empty()).then(|| names.join(" "))
  }

  /// The files of a sent message as a search ranks them (issue #2513): read from the message alone,
  /// without where their bytes are or their thumbnails, so a search over thousands of files reads
  /// nothing else per file. The page the search shows reads its files in full.
  pub(crate) fn searched_files(
    &self,
    stored: &StoredMessage,
    maybe_importer: Option<UserId>,
  ) -> Vec<FileInfo> {
    let message = ui_message_id(stored);
    let authorship = Authorship::of(stored, maybe_importer);
    let (maybe_sender, maybe_sent_at) = (authorship.maybe_account(), Some(authorship.sent_at_ms));
    let maybe_imported_author = authorship
      .maybe_origin
      .map(|origin| imported_author_view(&origin.author));
    attachments_of(&stored.content)
      .into_iter()
      .map(|attachment| FileInfo {
        conversation: stored.conversation_id,
        message,
        file_id: attachment.attachment_id.to_string(),
        file_name: attachment.file_name.clone(),
        media_type: attachment.media_type.clone(),
        size_bytes: attachment.size_bytes,
        maybe_thumbnail: None,
        transfer: FileTransfer::Remote,
        maybe_sender,
        maybe_sent_at,
        maybe_imported_author: maybe_imported_author.clone(),
        maybe_dimensions: None,
        maybe_duration_ms: None,
        maybe_waveform: None,
        maybe_content_sha256: None,
        maybe_motion: None,
      })
      .collect()
  }

  /// Progress of one file of an upload: the bytes sent while it goes up, all once it is up.
  fn upload_transfer(&self, file: &PendingFile) -> FileTransfer {
    match file.maybe_failure {
      Some(reason) => self.upload_failed(file.size_bytes, file.role, reason),
      None => running_upload(file, self.transfers()),
    }
  }

  /// Why an own file did not go up; one that is too large names the limit it is over. A limit
  /// raised since then isn't named: the file fits now.
  fn upload_failed(&self, size_bytes: u64, role: FileRole, failure: TransferFailure) -> FileTransfer {
    let maybe_limit = match (failure, role) {
      (TransferFailure::TooLarge, FileRole::Attachment) => self.ui_max_upload_bytes(),
      (TransferFailure::TooLarge, FileRole::Motion) => {
        Some(crate::client::stored_motion_limits(self.store_ref()).max_bytes)
      },
      _ => None,
    };
    FileTransfer::UploadFailed {
      reason: failure_view(failure),
      maybe_limit_bytes: maybe_limit.filter(|limit| size_bytes > *limit),
    }
  }

  /// A picture's motion part as the UI sees it (issue #2181).
  fn motion_view(&self, motion: &AttachmentRef) -> MotionInfo {
    MotionInfo {
      file_id: motion.attachment_id.to_string(),
      media_type: motion.media_type.clone(),
      size_bytes: motion.size_bytes,
      maybe_duration_ms: motion.maybe_duration_ms,
      transfer: self.download_view(motion.attachment_id, motion.size_bytes),
    }
  }

  /// Where the bytes of a received file are: not here, coming, saved, or failed.
  pub(crate) fn download_view(&self, attachment: AttachmentId, size_bytes: u64) -> FileTransfer {
    match self.read(transfer_state(self.store_ref(), attachment)) {
      // Opened (the picture, the viewer) or saved right now: how far it got.
      _ if self.transfers().progress(attachment).is_some() => {
        let maybe_progress = self.transfers().progress(attachment);
        FileTransfer::Downloading {
          done_bytes: maybe_progress.map_or(0, |progress| progress.of_size(size_bytes)),
          total_bytes: size_bytes,
        }
      },
      None => FileTransfer::Remote,
      Some(TransferState::Downloading { total_bytes }) => FileTransfer::Downloading {
        done_bytes: 0,
        total_bytes,
      },
      // A download whose file is gone (wiped at sign-out, cleared by the system) is remote
      // again.
      Some(TransferState::Local { path }) if std::path::Path::new(&path).is_file() => {
        FileTransfer::Local { path }
      },
      Some(TransferState::Local { .. }) => FileTransfer::Remote,
      Some(TransferState::Failed { reason }) => FileTransfer::Failed {
        reason: failure_view(reason),
      },
    }
  }

  /// Stores the message right away and leaves the files to the engine, which uploads them and
  /// then sends the message.
  pub(crate) fn ui_send_files(
    &self,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    body: &str,
    meta: MessageMeta,
    files: Vec<OutgoingFile>,
    maybe_id: Option<ClientMessageId>,
  ) -> Option<ClientMessageId> {
    // The same action again (a retry after a lost answer): its files are stored or going up already.
    if let Some(id) = maybe_id
      && matches!(self.store_ref().message(conversation, id), Ok(Some(_)))
    {
      return None;
    }
    let content = self.text_mentioning(conversation, body, meta);
    let id = maybe_id.unwrap_or_else(ClientMessageId::random);
    // Files of the draft (#1220) are up or going up already; the rest are read now.
    let data = self.read(crate::client::stored_account_data(self.store_ref()));
    let mut taken = Vec::new();
    let mut pending = Vec::with_capacity(files.len());
    let mut gone = Vec::new();
    for mut file in files {
      let maybe_motion = file.maybe_motion.take();
      let before = pending.len();
      let (file_name, media_type) = (file.file_name.clone(), file.media_type.clone());
      self.take_outgoing_file(&data, conversation, maybe_thread, file, &mut pending, &mut taken);
      // The motion goes up beside its picture (issue #2181), also when the picture is a draft's
      // file that is up already: a draft holds no motion, the app hands it over as it sends.
      if let (Some(motion), Some(picture)) = (maybe_motion, pending.get(before)) {
        let maybe_part = self.motion_part(picture, motion);
        pending.extend(maybe_part);
      }
      if pending.len() == before {
        gone.push(gone_draft_file(file_name, media_type));
      }
    }
    // Nothing is left to send: the message stays unsent and names what is gone (#2820).
    if pending.is_empty() && content.is_blank() {
      pending = gone;
    }
    let upload = PendingUpload {
      conversation_id: conversation,
      client_message_id: id,
      files: pending,
      purpose: UploadPurpose::Message,
    };
    // Together, and the files first: a message in the outbox without them would go out empty.
    let stored = crate::store::write_group(self.store_ref(), || {
      save_pending_upload(self.store_ref(), &upload)?;
      Ok::<_, CoreError>(self.enqueue_as(conversation, maybe_thread, content, Some(id)))
    });
    match stored {
      Ok(maybe_stored) => maybe_stored?,
      Err(error) => {
        tracing::error!(%error, "could not store the files to upload");
        return None;
      },
    };
    if !taken.is_empty() {
      self.command(CoreCommand::TakeDraftFiles { ids: taken });
    }
    self.command(CoreCommand::UploadFiles);
    Some(id)
  }

  /// Puts one file of a message to send into `pending`: read now, or taken from the draft (#1220),
  /// whose IDs go into `taken`.
  fn take_outgoing_file(
    &self,
    data: &crate::account_data::AccountData,
    conversation: ConversationId,
    maybe_thread: Option<ThreadId>,
    file: OutgoingFile,
    pending: &mut Vec<PendingFile>,
    taken: &mut Vec<String>,
  ) {
    let maybe_draft_id = match &file.source {
      FileSource::Draft { id } => Some(id.clone()),
      _ => file.maybe_draft_id.clone(),
    };
    let Some(id) = maybe_draft_id else {
      pending.extend(pending_file(file));
      return;
    };
    let is_from_draft_only = matches!(file.source, FileSource::Draft { .. });
    match self.take_draft_file(data, conversation, maybe_thread, &id) {
      Some(TakenDraftFile::OnDevice(taken_file)) => pending.push(taken_file),
      Some(TakenDraftFile::Uploaded(taken_file)) => {
        taken.push(id);
        pending.push(taken_file);
      },
      // The server's copy is gone or about to be: out of the draft, and sent from the file the
      // app still has if it picked it here (the composer marks it otherwise, so it isn't sent).
      Some(TakenDraftFile::Expired) => {
        taken.push(id);
        if !is_from_draft_only {
          pending.extend(pending_file(file));
        }
      },
      // Removed on another device meanwhile: the message goes without it.
      None if is_from_draft_only => {
        tracing::debug!(conversation_id = %conversation, "a draft's file to send is gone");
      },
      // Its attachment hasn't reached the core yet: read it now, and don't attach it later.
      None => {
        if let Err(error) = note_sent_draft_file(self.store_ref(), &id) {
          tracing::warn!(%error, "a sent draft's file was not noted");
        }
        pending.extend(pending_file(file));
      },
    }
  }

  /// The motion part of a Live Photo or Motion Photo to send right after its picture (issue
  /// #2181): only on a picture, as a video, within the limits the server published. Not allowed:
  /// none, the app shouldn't have offered it. Too large: a failed file, so the picture goes alone
  /// and the sender sees why.
  fn motion_part(&self, picture: &PendingFile, motion: OutgoingMotion) -> Option<PendingFile> {
    if !picture.media_type.starts_with("image/") || !motion.media_type.starts_with("video/") {
      tracing::debug!("a motion part that isn't a video of a picture is not sent");
      return None;
    }
    let limits = crate::client::stored_motion_limits(self.store_ref());
    if !limits.is_allowed {
      tracing::debug!("motion parts are off on this server; the picture goes alone");
      return None;
    }
    let mut part = pending_file(OutgoingFile {
      file_name: motion_file_name(&picture.file_name, &motion.media_type),
      media_type: motion.media_type,
      source: motion.source,
      maybe_thumbnail: None,
      maybe_duration_ms: motion.maybe_duration_ms,
      maybe_waveform: None,
      maybe_draft_id: None,
      maybe_motion: None,
    })?;
    part.role = FileRole::Motion;
    if !limits.admits(part.size_bytes) {
      part.maybe_failure = Some(TransferFailure::TooLarge);
    }
    Some(part)
  }

  /// "Cancel" on a file still going up; the host drops its running upload and sends the rest.
  pub(crate) fn ui_cancel_upload(&self, conversation: ConversationId, message: MessageId, file_id: &str) {
    let Some(index) = file_id
      .strip_prefix("pending-")
      .and_then(|index| index.parse::<usize>().ok())
    else {
      return;
    };
    let Some(stored) = self.find_stored(conversation, message) else {
      return;
    };
    match cancel_pending_file(self.store_ref(), conversation, stored.client_message_id, index) {
      Ok(true) => self.command(CoreCommand::UploadFiles),
      Ok(false) => {},
      Err(error) => tracing::error!(%error, "could not cancel the upload"),
    }
  }

  pub(crate) fn ui_cancel_message_upload(&self, conversation: ConversationId, message: MessageId) {
    let Some(stored) = self.find_stored(conversation, message) else {
      return;
    };
    match cancel_pending_upload(self.store_ref(), conversation, stored.client_message_id) {
      Ok(true) => self.command(CoreCommand::UploadFiles),
      Ok(false) => {},
      Err(error) => tracing::error!(%error, "could not cancel the message's upload"),
    }
  }

  /// Newest first. Reads only the messages that can have files (issue #1790): those still in the
  /// outbox, the sent ones with attachments through the store's index of them, and those whose
  /// uploads failed, by their records; not the whole conversation and a lookup per message.
  pub(crate) fn ui_conversation_files(&self, conversation: ConversationId) -> Vec<FileInfo> {
    self.newest_conversation_files(conversation, usize::MAX).0
  }

  /// The newest `limit` files of the conversation, as [`Self::ui_conversation_files`] lists them:
  /// the Files & links tab pages through them (issue #1814), so a channel with thousands of files
  /// reads the messages of the page and the index up to them, not all of them.
  pub(crate) fn ui_conversation_files_page(&self, conversation: ConversationId, limit: usize) -> FilesPage {
    let (files, sent_messages) = self.newest_conversation_files(conversation, limit.saturating_add(1));
    let mut page = FilesPage::of_found(files, limit);
    // A message lists at least one file, so one more message read than asked for means more.
    page.has_more |= sent_messages > limit;
    page
  }

  /// The files of the messages not sent yet, of those whose uploads failed, and of the newest
  /// `max_sent` sent messages with files, newest first; with the number of sent messages read.
  fn newest_conversation_files(
    &self,
    conversation: ConversationId,
    max_sent: usize,
  ) -> (Vec<FileInfo>, usize) {
    let store = self.store_ref();
    let mut messages = self.read(
      store
        .messages_at(conversation, MessageSlot::Pending)
        .map_err(CoreError::from),
    );
    let sent = self.attached_messages(conversation, Attached::Any, AttachedRange::Older(None), max_sent);
    let sent_messages = sent.len();
    messages.extend(sent);
    let failed_prefix = failed_uploads_prefix(conversation);
    let failed = store
      .list_prefix(Table::FileTransfers, &failed_prefix)
      .unwrap_or_default();
    for (key, _) in failed {
      let Some(client_message_id) = key
        .strip_prefix(&failed_prefix)
        .and_then(|hex| ClientMessageId::from_hex(hex).ok())
      else {
        continue;
      };
      if !messages
        .iter()
        .any(|stored| stored.client_message_id == client_message_id)
      {
        messages.extend(
          self.read(
            store
              .message(conversation, client_message_id)
              .map_err(CoreError::from),
          ),
        );
      }
    }
    messages.sort_by_key(|stored| std::cmp::Reverse(stored.order()));
    messages.dedup_by_key(|stored| stored.client_message_id);
    let maybe_importer = self.importer();
    let files = messages
      .iter()
      .flat_map(|stored| self.files_of(stored, maybe_importer))
      .collect();
    (files, sent_messages)
  }

  /// A page of at most `max_messages` messages with pictures or videos at `anchor`, newest first
  /// (the image viewer pages through them, #274). The store reads only the page: the viewer must
  /// neither rebuild the thumbnails of a whole conversation nor read all of its messages.
  pub(crate) fn ui_conversation_media(
    &self,
    conversation: ConversationId,
    anchor: MediaAnchor,
    max_messages: usize,
  ) -> MediaPage {
    if max_messages == 0 {
      return MediaPage::default();
    }
    // One more than asked for tells whether there are more beyond.
    let older = |from: Option<MessageId>, count: usize| {
      self.attached_messages(
        conversation,
        Attached::Media,
        AttachedRange::Older(from),
        count.saturating_add(1),
      )
    };
    let newer = |from: MessageId, count: usize| {
      self.attached_messages(
        conversation,
        Attached::Media,
        AttachedRange::Newer(Some(from)),
        count.saturating_add(1),
      )
    };
    let maybe_anchor_message = match anchor {
      MediaAnchor::Around(around) => self.media_message(conversation, around),
      _ => None,
    };
    let (newest_first, has_older, has_newer) = match (anchor, maybe_anchor_message) {
      (MediaAnchor::Around(around), Some(anchor_message)) => {
        // The message itself counts on the older side.
        let newer_count = max_messages / 2;
        let older_count = max_messages.saturating_sub(newer_count + 1);
        let mut newer_page = newer(around, newer_count);
        let has_newer = newer_page.len() > newer_count;
        newer_page.truncate(newer_count);
        newer_page.reverse();
        let mut older_page = older(Some(around), older_count);
        let has_older = older_page.len() > older_count;
        older_page.truncate(older_count);
        newer_page.push(anchor_message);
        newer_page.extend(older_page);
        (newer_page, has_older, has_newer)
      },
      (MediaAnchor::Older(from), _) => {
        let mut page = older(Some(from), max_messages);
        let has_older = page.len() > max_messages;
        page.truncate(max_messages);
        (page, has_older, true)
      },
      (MediaAnchor::Newer(from), _) => {
        let mut page = newer(from, max_messages);
        let has_newer = page.len() > max_messages;
        page.truncate(max_messages);
        page.reverse();
        (page, true, has_newer)
      },
      // Also a message that is gone: the newest page.
      (MediaAnchor::Newest | MediaAnchor::Around(_), _) => {
        let mut page = older(None, max_messages);
        let has_older = page.len() > max_messages;
        page.truncate(max_messages);
        (page, has_older, false)
      },
    };
    let maybe_importer = self.importer();
    MediaPage {
      files: newest_first
        .iter()
        .flat_map(|stored| self.files_of(stored, maybe_importer))
        .collect(),
      has_older,
      has_newer,
    }
  }

  pub(crate) fn attached_messages(
    &self,
    conversation: ConversationId,
    kind: Attached,
    range: AttachedRange,
    limit: usize,
  ) -> Vec<StoredMessage> {
    self.read(
      self
        .store_ref()
        .attached_messages(conversation, kind, range, limit)
        .map_err(CoreError::from),
    )
  }

  /// The message with this server ID, when it has pictures or videos (one indexed read).
  fn media_message(&self, conversation: ConversationId, message: MessageId) -> Option<StoredMessage> {
    self
      .read(
        self
          .store_ref()
          .message_by_server_id(conversation, message)
          .map_err(CoreError::from),
      )
      .filter(StoredMessage::has_media)
  }

  pub(crate) fn ui_download_file(&self, conversation: ConversationId, message: MessageId) {
    let Some(stored) = self.find_stored(conversation, message) else {
      return;
    };
    for attachment in attachments_of(&stored.content) {
      self.command(CoreCommand::DownloadFile {
        conversation,
        attachment: attachment.attachment_id,
      });
    }
  }

  pub(crate) fn ui_download_attachment(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) {
    match self.attachment_ref(conversation, message, file_id) {
      Some(attachment) => self.command(CoreCommand::DownloadFile {
        conversation,
        attachment: attachment.attachment_id,
      }),
      None => tracing::warn!(conversation_id = %conversation, "downloading a file that isn't loaded"),
    }
  }

  /// One file of a message, with the key to decrypt it ([`crate::Client::open_attachment`]).
  /// `file_id` is the [`FileInfo::file_id`] the UI got.
  pub fn attachment_ref(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<AttachmentRef> {
    let stored = self.find_stored(conversation, message)?;
    let attachment = file_id.parse::<AttachmentId>().ok()?;
    // A picture's motion part opens and saves like the message's own files (issue #2181).
    find_file(&stored.content, attachment).cloned()
  }

  /// [`Self::attachment_ref`] for showing it, with the most bytes to read of it: a picture's
  /// motion part (#2181) at most [`teamcraft_proto::MAX_MOTION_BYTES_LIMIT`], whatever its sender
  /// claims; any other file the viewer's cap.
  pub fn viewed_file(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<(AttachmentRef, u64)> {
    let stored = self.find_stored(conversation, message)?;
    let attachment = file_id.parse::<AttachmentId>().ok()?;
    let is_motion = attachments_of(&stored.content)
      .into_iter()
      .all(|file| file.attachment_id != attachment);
    let reference = find_file(&stored.content, attachment)?.clone();
    let max_bytes = match is_motion {
      true => teamcraft_proto::MAX_MOTION_BYTES_LIMIT,
      false => crate::MAX_VIEWER_BYTES,
    };
    Some((reference, max_bytes))
  }

  pub(crate) fn ui_create_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    options: ShareLinkOptions,
  ) {
    let Some(attachment) = self.attachment_id(conversation, message, file_id) else {
      tracing::warn!(conversation_id = %conversation, "sharing a file that isn't loaded");
      return;
    };
    self.command(CoreCommand::CreateShareLink {
      conversation,
      attachment,
      maybe_expires_in_seconds: options.maybe_expires_in_seconds,
      maybe_max_downloads: options.maybe_max_downloads,
      maybe_password: options.maybe_password.map(RedactedText),
    });
  }

  pub(crate) fn ui_revoke_share_link(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
    share_id: &str,
  ) {
    let Some(attachment) = self.attachment_id(conversation, message, file_id) else {
      return;
    };
    self.command(CoreCommand::RevokeShareLink {
      conversation,
      attachment,
      share_id: share_id.to_owned(),
    });
  }

  pub(crate) fn ui_refresh_share_links(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) {
    let Some(attachment) = self.attachment_id(conversation, message, file_id) else {
      return;
    };
    self.command(CoreCommand::RefreshShareLinks { attachment });
  }

  pub(crate) fn ui_share_links(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Vec<ShareLink> {
    let Some(attachment) = self.attachment_id(conversation, message, file_id) else {
      return Vec::new();
    };
    self
      .read(share_links(self.store_ref(), attachment))
      .into_iter()
      .map(|link| ShareLink {
        file_id: link.attachment_id.to_string(),
        share_id: link.share_id,
        download_count: link.download_count,
        url: link.url,
        maybe_expires_at: link.maybe_expires_at,
        maybe_max_downloads: link.maybe_max_downloads,
        has_password: link.has_password,
      })
      .collect()
  }

  /// The downloads list: every recorded save to disk, newest first, with the bytes that arrived.
  /// The browser has its own list: none of this is in its build (a guest's download budget).
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn ui_downloads(&self) -> Option<Vec<DownloadEntry>> {
    let records = self.read(download_records(self.store_ref()).map(Some))?;
    Some(
      records
        .into_iter()
        .map(|record| download_entry(record, self.transfers()))
        .collect(),
    )
  }

  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) fn ui_control_download(&self, file_id: &str, control: DownloadControl) {
    let Ok(attachment) = file_id.parse::<AttachmentId>() else {
      tracing::warn!("controlling a download that isn't one");
      return;
    };
    let control = match control {
      DownloadControl::Pause => crate::downloads::DownloadControl::Pause,
      DownloadControl::Resume => crate::downloads::DownloadControl::Resume,
      DownloadControl::Cancel => crate::downloads::DownloadControl::Cancel,
      DownloadControl::Forget => crate::downloads::DownloadControl::Forget,
      DownloadControl::Open => crate::downloads::DownloadControl::Open,
      DownloadControl::Reveal => crate::downloads::DownloadControl::Reveal,
      DownloadControl::OpenWhenDone => crate::downloads::DownloadControl::OpenWhenDone,
      DownloadControl::KeepClosed => crate::downloads::DownloadControl::KeepClosed,
    };
    self.command(CoreCommand::ControlDownload { attachment, control });
  }

  /// The largest file (plain size) this client uploads: what fits the limit the server
  /// published, or the default for servers that don't, and no more than the host's own cap.
  pub(crate) fn ui_max_upload_bytes(&self) -> Option<u64> {
    let maybe_cap: Option<u64> = self
      .read(records::get_json::<Option<u64>>(
        self.store_ref(),
        Table::Account,
        crate::client::MAX_UPLOAD_KEY,
      ))
      .flatten();
    let maybe_published: Option<u64> = self
      .read(records::get_json::<Option<u64>>(
        self.store_ref(),
        Table::Account,
        crate::client::SERVER_ATTACHMENT_LIMIT_KEY,
      ))
      .flatten();
    let maybe_server = match maybe_published {
      Some(limit) => Some(
        teamcraft_crypto::attachment::max_plaintext_len(
          limit,
          teamcraft_crypto::attachment::DEFAULT_CHUNK_SIZE,
        )
        .unwrap_or(0),
      ),
      None => Some(crate::client::DEFAULT_MAX_UPLOAD_BYTES),
    };
    match (maybe_server, maybe_cap) {
      (Some(server), Some(cap)) => Some(server.min(cap)),
      (maybe_server, _) => maybe_server,
    }
  }

  /// The attachment ID of one file of a message; `None` if the message has no such file.
  fn attachment_id(
    &self,
    conversation: ConversationId,
    message: MessageId,
    file_id: &str,
  ) -> Option<AttachmentId> {
    let stored = self.find_stored(conversation, message)?;
    attachments_of(&stored.content)
      .into_iter()
      .map(|attachment| attachment.attachment_id)
      .find(|attachment| attachment.to_string() == file_id)
  }
}

/// A file the app hands over, to upload; `None` for a draft's file, which is uploaded already
/// ([`CoreChatBackend::take_draft_file`]).
pub(crate) fn pending_file(file: OutgoingFile) -> Option<PendingFile> {
  let (source, size_bytes) = match file.source {
    FileSource::Bytes { bytes } => {
      let size = bytes.len() as u64;
      (
        UploadSource::Bytes {
          bytes: Base64Bytes::new(bytes),
        },
        size,
      )
    },
    FileSource::Path { path } => {
      let size = file_size(&path);
      (UploadSource::Path { path }, size)
    },
    FileSource::Picked { handle, size_bytes } => (UploadSource::Picked { handle }, size_bytes),
    FileSource::Draft { .. } => return None,
  };
  // Read from the header only: the pending message reserves the picture's space at once.
  let maybe_dimensions = match &source {
    UploadSource::Bytes { bytes } => crate::thumbnail::image_dimensions(bytes.as_slice(), &file.media_type)
      .map(|(width, height)| ImageDimensions { width, height }),
    UploadSource::Path { .. } | UploadSource::Picked { .. } => None,
  };
  Some(PendingFile {
    file_name: file.file_name,
    media_type: file.media_type,
    source,
    size_bytes,
    maybe_done: None,
    maybe_failure: None,
    maybe_slot: None,
    maybe_parts: None,
    retry: UploadRetry::default(),
    maybe_thumbnail: file.maybe_thumbnail.map(Base64Bytes::new),
    maybe_dimensions,
    maybe_duration_ms: file.maybe_duration_ms,
    maybe_waveform: file
      .maybe_waveform
      .and_then(|bytes| Waveform::checked(&bytes))
      .map(|waveform| Base64Bytes::new(waveform.into_bytes())),
    is_held: false,
    role: FileRole::Attachment,
  })
}

/// A draft's file that is no longer there to send, as a file of the message that failed.
fn gone_draft_file(file_name: String, media_type: String) -> PendingFile {
  PendingFile {
    file_name,
    media_type,
    source: UploadSource::Bytes {
      bytes: Base64Bytes::new(Vec::new()),
    },
    size_bytes: 0,
    maybe_done: None,
    maybe_failure: Some(TransferFailure::Missing),
    maybe_slot: None,
    maybe_parts: None,
    retry: UploadRetry::default(),
    maybe_thumbnail: None,
    maybe_dimensions: None,
    maybe_duration_ms: None,
    maybe_waveform: None,
    is_held: false,
    role: FileRole::Attachment,
  }
}

/// The motion part's name: the picture's, with the video's extension (`IMG_0001.HEIC` →
/// `IMG_0001.mp4`), so a saved pair sorts together.
fn motion_file_name(picture: &str, media_type: &str) -> String {
  let stem = picture.rsplit_once('.').map_or(picture, |(stem, _)| stem);
  let extension = match media_type {
    "video/quicktime" => "mov",
    "video/webm" => "webm",
    _ => "mp4",
  };
  format!("{stem}.{extension}")
}

#[cfg(not(target_arch = "wasm32"))]
fn file_size(path: &str) -> u64 {
  std::fs::metadata(path).map_or(0, |metadata| metadata.len())
}

#[cfg(target_arch = "wasm32")]
fn file_size(_path: &str) -> u64 {
  0
}

/// Progress of one file that hasn't failed for good: going up, stalled, or up.
fn running_upload(file: &PendingFile, transfers: &Transfers) -> FileTransfer {
  if file.maybe_done.is_none()
    && let Some(cause) = file.retry.stall_cause()
  {
    // The stall says why (#742): an outage of the storage reads differently from a network failure.
    return FileTransfer::UploadStalled {
      reason: match cause {
        RetryCause::Network => FileFailure::Network,
        RetryCause::StorageUnavailable => FileFailure::StorageUnavailable,
      },
    };
  }
  let done_bytes = match (&file.maybe_done, &file.maybe_slot) {
    (Some(_), _) => file.size_bytes,
    (None, Some(slot)) => transfers
      .progress(slot.attachment_id)
      .map_or(0, |progress| progress.of_size(file.size_bytes)),
    (None, None) => 0,
  };
  FileTransfer::Uploading {
    done_bytes,
    total_bytes: file.size_bytes,
    failed_attempts: file.retry.failed_attempts(),
  }
}

/// A record as the list shows it: a running download's bytes from its transfer, a stopped one's
/// from its partial file.
#[cfg(not(target_arch = "wasm32"))]
fn download_entry(record: DownloadRecord, transfers: &Transfers) -> DownloadEntry {
  let maybe_progress = transfers.progress(record.attachment_id);
  let state = match record.status {
    DownloadStatus::Running => DownloadState::Active,
    DownloadStatus::Waiting => DownloadState::Retrying {
      reason: match record.retry {
        UploadRetry::Waiting {
          cause: RetryCause::StorageUnavailable,
          ..
        } => FileFailure::StorageUnavailable,
        _ => FileFailure::Network,
      },
    },
    DownloadStatus::Paused => DownloadState::Paused,
    DownloadStatus::Cancelled => DownloadState::Cancelled,
    DownloadStatus::Saved { .. } => DownloadState::Saved,
    DownloadStatus::Failed { reason } => DownloadState::Failed {
      reason: failure_view(reason),
    },
  };
  let done_bytes = match (&state, maybe_progress) {
    (DownloadState::Saved, _) => record.size_bytes,
    (_, Some(progress)) => progress.done_bytes,
    _ => partial_bytes(record.maybe_partial_path.as_deref()),
  };
  DownloadEntry {
    file_id: record.attachment_id.to_string(),
    conversation: record.conversation_id,
    file_name: record.file_name,
    total_bytes: record.size_bytes,
    done_bytes,
    started_at_ms: record.started_at_ms,
    state,
    is_open_when_done: record.is_open_when_done,
  }
}

#[cfg(not(target_arch = "wasm32"))]
fn partial_bytes(maybe_path: Option<&str>) -> u64 {
  maybe_path
    .and_then(|path| std::fs::metadata(path).ok())
    .map_or(0, |meta| meta.len())
}

fn failure_view(reason: TransferFailure) -> FileFailure {
  match reason {
    TransferFailure::TooLarge => FileFailure::TooLarge,
    TransferFailure::Network => FileFailure::Network,
    TransferFailure::Corrupted => FileFailure::Corrupted,
    TransferFailure::LocalFile => FileFailure::LocalFile,
    TransferFailure::StorageUnavailable => FileFailure::StorageUnavailable,
    TransferFailure::Missing => FileFailure::Missing,
    TransferFailure::Intercepted => FileFailure::Intercepted,
  }
}

/// A voice message's waveform for the app: only one that passes the checks, else the file is a
/// plain audio file (a sender's malformed waveform doesn't reach the UI).
fn waveform_view(maybe_waveform: Option<&Base64Bytes>) -> Option<Vec<u8>> {
  maybe_waveform
    .and_then(|bytes| Waveform::checked(bytes.as_slice()))
    .map(Waveform::into_bytes)
}
