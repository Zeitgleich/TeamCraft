//! Downloading a file to disk, or in the browser to its download folder.

use teamcraft_proto::{AttachmentId, ConversationId};

use crate::api::{ApiError, ServerApi};
#[cfg(target_arch = "wasm32")]
use crate::client::attachments::BlobDownload;
use crate::client::disk_downloads::DownloadTarget;
use crate::client::{Client, disk_downloads};
use crate::error::CoreError;
#[cfg(target_arch = "wasm32")]
use crate::file_name::{MAX_SAVED_NAME_BYTES, safe_file_name};
use crate::store::{AttachmentRef, LocalStore, Table};

#[cfg(not(target_arch = "wasm32"))]
use super::saving::create_unique;
#[cfg(target_arch = "wasm32")]
use super::saving::save_in_browser;
use super::{TransferState, find_attachment, set_transfer};

/// Largest file the browser saves: it holds the decrypted bytes in memory until the `<a download>`
/// click, so bigger files wait for streaming downloads. Native builds write to disk and have no cap.
#[cfg(target_arch = "wasm32")]
pub(in crate::client) const MAX_DOWNLOAD_BYTES: Option<u64> = Some(256 * 1024 * 1024);
#[cfg(not(target_arch = "wasm32"))]
pub(in crate::client) const MAX_DOWNLOAD_BYTES: Option<u64> = None;

impl DiskDownload {
  pub fn attachment_id(&self) -> AttachmentId {
    self.download.attachment_id()
  }

  /// Receives the rest of the file, checks and decrypts it and writes it into the download
  /// directory.
  #[cfg(not(target_arch = "wasm32"))]
  pub async fn save(self) -> Result<String, CoreError> {
    let Self {
      download,
      maybe_directory,
      maybe_target,
    } = self;
    if let Some(path) = maybe_target {
      // The user picked this file in a save dialog, which asked before replacing one. Written in
      // place, not through a temporary file beside it: on macOS the save dialog grants access to
      // the picked file only, not to other files in a protected folder (Downloads, Documents).
      // Opened only once the whole blob is in and checked, so a failed transfer leaves the picked
      // file as it was.
      let verified = download.receive().await?;
      let file = std::fs::File::create(&path).map_err(CoreError::LocalFile)?;
      verified.write_into(file, &path)?;
      return Ok(path.to_string_lossy().into_owned());
    }
    let directory =
      maybe_directory.ok_or_else(|| CoreError::InvalidRequest("no download directory configured".into()))?;
    let file_name = download.reference().file_name.clone();
    let verified = download.receive().await?;
    std::fs::create_dir_all(&directory).map_err(CoreError::LocalFile)?;
    let (file, path) = create_unique(&directory, &file_name)?;
    verified.write_into(file, &path)?;
    Ok(path.to_string_lossy().into_owned())
  }

  /// The browser has no download directory: the decrypted file is handed to the browser through a
  /// temporary `<a download>` link, which saves it into the browser's download folder.
  #[cfg(target_arch = "wasm32")]
  pub async fn save(self) -> Result<String, CoreError> {
    let file_name = safe_file_name(&self.download.reference().file_name, MAX_SAVED_NAME_BYTES);
    let plaintext = self.download.open().await?;
    save_in_browser(plaintext.expose_secret(), &file_name)?;
    Ok(file_name)
  }
}

/// What a transfer to disk is for: each has a partial file of its own, so a copy and a save of the
/// same file at once never write the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskPurpose {
  /// The user saves the file.
  Save,
  /// A copy for another app ([`Client::start_file_copy`]).
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  Copy,
}

/// The transfer of a [`DiskDownload`]: natively ranged into a partial file, in the browser whole.
#[cfg(not(target_arch = "wasm32"))]
type DiskTransfer = disk_downloads::RangedDownload;
#[cfg(target_arch = "wasm32")]
type DiskTransfer = BlobDownload;

/// A file on its way to disk (or, in the browser, to its download folder), detached from the client
/// like a [`crate::client::BlobDownload`].
pub struct DiskDownload {
  download: DiskTransfer,
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  maybe_directory: Option<std::path::PathBuf>,
  /// The exact file to write (picked in a save dialog) instead of a new name in the directory.
  #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
  maybe_target: Option<std::path::PathBuf>,
}

impl DiskDownload {
  fn new(
    download: DiskTransfer,
    target: &DownloadTarget,
    maybe_download_dir: Option<std::path::PathBuf>,
  ) -> Self {
    let (maybe_directory, maybe_target) = match target {
      DownloadTarget::DownloadDirectory => (maybe_download_dir, None),
      DownloadTarget::File { path } => (maybe_download_dir, Some(std::path::PathBuf::from(path))),
      DownloadTarget::Folder { path } => (Some(std::path::PathBuf::from(path)), None),
    };
    Self {
      download,
      maybe_directory,
      maybe_target,
    }
  }
}

/// Forgets the downloads whose files were deleted (`paths`, by the app's trimming of its download
/// folder), so they show as remote at once and are fetched again when opened, instead of pointing a
/// viewer at a file that is gone. Returns how many it forgot.
pub fn forget_deleted_downloads(
  store: &impl LocalStore,
  paths: &[std::path::PathBuf],
) -> Result<usize, CoreError> {
  if paths.is_empty() {
    return Ok(0);
  }
  let mut forgotten = 0;
  for (key, bytes) in store.list(Table::FileTransfers)? {
    // Other records live in this table too (failed uploads, abandoned files): not a state, skipped.
    let Ok(TransferState::Local { path }) = serde_json::from_slice::<TransferState>(&bytes) else {
      continue;
    };
    if paths.iter().any(|deleted| deleted == std::path::Path::new(&path)) {
      store.delete(Table::FileTransfers, &key)?;
      forgotten += 1;
    }
  }
  Ok(forgotten)
}

/// Whether a file of `size_bytes` is over the platform's download cap (`None`: no cap).
fn exceeds_download_limit(size_bytes: u64, maybe_max_bytes: Option<u64>) -> bool {
  maybe_max_bytes.is_some_and(|max| size_bytes > max)
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Downloads and decrypts a file into the download directory; progress and the path are in
  /// [`transfer_state`].
  pub async fn download_attachment_to_disk(
    &mut self,
    conversation: ConversationId,
    attachment: AttachmentId,
  ) -> Result<String, CoreError> {
    let download = self.start_download_to_disk(conversation, attachment).await?;
    let saved = download.save().await;
    self.finish_download_to_disk(attachment, saved)
  }

  /// [`Self::download_attachment_to_disk`] for a host that runs the transfer beside its loop: marks
  /// the file as downloading and hands the transfer back ([`DiskDownload::save`], then
  /// [`Self::finish_download_to_disk`]).
  pub async fn start_download_to_disk(
    &mut self,
    conversation: ConversationId,
    attachment: AttachmentId,
  ) -> Result<DiskDownload, CoreError> {
    self
      .start_download_to_disk_at(conversation, attachment, DownloadTarget::DownloadDirectory)
      .await
  }

  /// [`Self::start_download_to_disk`] into `target`. The download is recorded
  /// ([`disk_downloads::DownloadRecord`]): natively it continues where it stopped after a network
  /// failure or a restart.
  pub async fn start_download_to_disk_at(
    &mut self,
    conversation: ConversationId,
    attachment: AttachmentId,
    target: DownloadTarget,
  ) -> Result<DiskDownload, CoreError> {
    let reference = find_attachment(&self.store, conversation, attachment)?
      .ok_or_else(|| CoreError::Corrupt("no such file in this conversation".into()))?;
    disk_downloads::record_start(&self.store, conversation, &reference, &target, self.now_ms())?;
    if exceeds_download_limit(reference.size_bytes, MAX_DOWNLOAD_BYTES) {
      let error = CoreError::InvalidRequest("the file is too large to download here".into());
      let too_large = Err(CoreError::Api(ApiError::BlobTooLarge {
        max_bytes: MAX_DOWNLOAD_BYTES.unwrap_or(u64::MAX),
      }));
      self.finish_download_to_disk(attachment, too_large)?;
      return Err(error);
    }
    set_transfer(
      &self.store,
      attachment,
      &TransferState::Downloading {
        total_bytes: reference.size_bytes,
      },
    )?;
    match self.start_disk_transfer(&reference, DiskPurpose::Save).await {
      Ok(download) => Ok(DiskDownload::new(
        download,
        &target,
        self.settings.maybe_download_dir.clone(),
      )),
      Err(error) => {
        let failed = Err(error);
        self.finish_download_to_disk(attachment, failed)?;
        Err(CoreError::InvalidRequest("the download could not start".into()))
      },
    }
  }

  /// Starts copying a file, decrypted, into `directory` under its own name made safe, for a host that
  /// hands it to another app (a file dragged out of a conversation, #208). Not one of the user's
  /// downloads: it is in no list, the file's card keeps its state, and nothing continues it. The
  /// host deletes the copy.
  #[cfg(not(target_arch = "wasm32"))]
  pub(crate) async fn start_file_copy(
    &self,
    reference: &AttachmentRef,
    directory: std::path::PathBuf,
  ) -> Result<DiskDownload, CoreError> {
    let download = self.start_disk_transfer(reference, DiskPurpose::Copy).await?;
    Ok(DiskDownload {
      download,
      maybe_directory: Some(directory),
      maybe_target: None,
    })
  }

  /// Records where a download to disk ended up, or why it failed.
  pub fn finish_download_to_disk(
    &mut self,
    attachment: AttachmentId,
    saved: Result<String, CoreError>,
  ) -> Result<String, CoreError> {
    let state = disk_downloads::record_finish(
      &self.store,
      attachment,
      &saved,
      self.now_ms(),
      &self.settings.upload_retry,
    )?;
    set_transfer(&self.store, attachment, &state)?;
    saved
  }

  /// The user paused (`Paused`) or cancelled (`Cancelled`) an unfinished download to disk; the
  /// host stopped its transfer. A cancelled one's partial file is deleted, a paused one continues
  /// from it when saved again. The file's card goes back to "on the server".
  pub fn stop_download_to_disk(
    &mut self,
    attachment: AttachmentId,
    status: disk_downloads::DownloadStatus,
  ) -> Result<(), CoreError> {
    let is_cancel = status == disk_downloads::DownloadStatus::Cancelled;
    let Some(before) = disk_downloads::record_stop(&self.store, attachment, status)? else {
      return Ok(());
    };
    #[cfg(not(target_arch = "wasm32"))]
    if is_cancel
      && let Some(partial) = &before.maybe_partial_path
      && let Err(error) = std::fs::remove_file(partial)
      && error.kind() != std::io::ErrorKind::NotFound
    {
      tracing::debug!(%error, "a cancelled download's partial file could not be deleted");
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (is_cancel, before);
    Ok(self.store.delete(Table::FileTransfers, &attachment.to_string())?)
  }

  /// Requests the file's blob: natively from where its partial file ends, in the browser whole.
  #[cfg(not(target_arch = "wasm32"))]
  async fn start_disk_transfer(
    &self,
    reference: &AttachmentRef,
    purpose: DiskPurpose,
  ) -> Result<DiskTransfer, CoreError> {
    // The apps always have a staging directory; tools and tests without one keep partial files in
    // the download directory, hidden, or in the temporary directory.
    let staging = match (
      &self.settings.maybe_upload_staging_dir,
      &self.settings.maybe_download_dir,
    ) {
      (Some(staging), _) => staging.clone(),
      (None, Some(directory)) => directory.join(".teamcraft"),
      (None, None) => std::env::temp_dir().join("teamcraft"),
    };
    let download = self.api.download_attachment(reference.attachment_id).await?;
    let progress = self
      .transfers
      .start(reference.attachment_id, reference.size_bytes);
    let partial = match purpose {
      DiskPurpose::Save => {
        let partial = disk_downloads::native::partial_path(&staging, reference.attachment_id);
        disk_downloads::record_partial(&self.store, reference.attachment_id, &partial.to_string_lossy())?;
        partial
      },
      DiskPurpose::Copy => disk_downloads::native::copy_partial_path(&staging, reference.attachment_id),
    };
    Ok(disk_downloads::RangedDownload::start(
      reference.clone(),
      partial,
      progress,
      |offset| self.api.get_blob_from_detached(&download.download_url, offset),
    ))
  }

  #[cfg(target_arch = "wasm32")]
  async fn start_disk_transfer(
    &self,
    reference: &AttachmentRef,
    _purpose: DiskPurpose,
  ) -> Result<DiskTransfer, CoreError> {
    self.start_download(reference, MAX_DOWNLOAD_BYTES).await
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use teamcraft_proto::ErrorCode;

  use crate::records;

  use super::super::queue::ABANDONED_KEY;
  use super::super::{TransferFailure, failure_of, transfer_state};

  /// A failed download keeps where it broke, so the card can say it (#807).
  #[test]
  fn a_failed_download_keeps_where_it_broke() {
    let api = |error: ApiError| failure_of(&CoreError::Api(error));
    assert_eq!(
      api(ApiError::Network("connection reset".into())),
      TransferFailure::Network
    );
    assert_eq!(
      api(ApiError::status(500, ErrorCode::Internal, "boom")),
      TransferFailure::Network
    );
    assert_eq!(
      api(ApiError::status(503, ErrorCode::Unavailable, "storage down")),
      TransferFailure::StorageUnavailable
    );
    assert_eq!(
      api(ApiError::status(404, ErrorCode::AttachmentNotFound, "gone")),
      TransferFailure::Missing
    );
    assert_eq!(
      api(ApiError::Intercepted {
        kind: crate::api::Interception::UntrustedCertificate,
        detail: "unknown issuer".into(),
      }),
      TransferFailure::Intercepted
    );
    assert_eq!(
      failure_of(&CoreError::Corrupt(
        "attachment blob doesn't match its hash".into()
      )),
      TransferFailure::Corrupted
    );
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    let error = CoreError::LocalFile(denied);
    assert_eq!(failure_of(&error), TransferFailure::LocalFile);
    assert!(
      error
        .to_string()
        .starts_with("writing the file on this device failed")
    );
  }

  #[test]
  fn only_capped_platforms_refuse_large_downloads() {
    assert!(!exceeds_download_limit(u64::MAX, None));
    assert!(!exceeds_download_limit(100, Some(100)));
    assert!(exceeds_download_limit(101, Some(100)));
    // Native builds write to disk and have no cap; the browser does.
    assert_eq!(MAX_DOWNLOAD_BYTES.is_some(), cfg!(target_arch = "wasm32"));
  }

  #[test]
  fn deleted_downloads_are_forgotten_and_everything_else_stays() {
    let store = crate::store::MemoryStore::new();
    use teamcraft_proto::{Id, Snowflake};
    let id = |raw: i64| AttachmentId::from_snowflake(Snowflake::new(raw).unwrap());
    let (gone, kept, coming) = (id(1), id(2), id(3));
    set_transfer(
      &store,
      gone,
      &TransferState::Local {
        path: "/downloads/old.png".into(),
      },
    )
    .unwrap();
    set_transfer(
      &store,
      kept,
      &TransferState::Local {
        path: "/downloads/new.png".into(),
      },
    )
    .unwrap();
    set_transfer(&store, coming, &TransferState::Downloading { total_bytes: 9 }).unwrap();
    records::put_json(&store, Table::FileTransfers, ABANDONED_KEY, &vec![kept]).unwrap();

    let deleted = [std::path::PathBuf::from("/downloads/old.png")];
    assert_eq!(forget_deleted_downloads(&store, &deleted).unwrap(), 1);

    assert_eq!(
      transfer_state(&store, gone).unwrap(),
      None,
      "shows as remote again"
    );
    assert_eq!(
      transfer_state(&store, kept).unwrap(),
      Some(TransferState::Local {
        path: "/downloads/new.png".into()
      })
    );
    assert!(transfer_state(&store, coming).unwrap().is_some());
    assert!(
      records::get_json::<Vec<AttachmentId>>(&store, Table::FileTransfers, ABANDONED_KEY)
        .unwrap()
        .is_some(),
      "records of another kind stay"
    );
    assert_eq!(forget_deleted_downloads(&store, &[]).unwrap(), 0);
  }
}
