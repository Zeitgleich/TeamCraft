//! The plaintext copies staged for an upload, removed once no upload needs them.

use crate::api::ServerApi;
use crate::client::Client;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

use super::queue::is_finished;
use super::{PendingUpload, UploadSource};

/// Deletes the staged plaintext copies in `staging` that no pending upload refers to: files taken
/// out of the composer before sending, or left by an app that was stopped first. Returns how many
/// were deleted. Call it before the app stages new files (when the client opens).
#[cfg(not(target_arch = "wasm32"))]
pub fn sweep_staged_copies(store: &impl LocalStore, staging: &std::path::Path) -> Result<usize, CoreError> {
  let uploads: Vec<PendingUpload> = records::list_json(store, Table::PendingUploads)?;
  let referenced: std::collections::HashSet<std::path::PathBuf> = uploads
    .iter()
    .flat_map(|upload| upload.files.iter())
    .filter_map(|file| match &file.source {
      UploadSource::Path { path } => Some(std::path::PathBuf::from(path)),
      UploadSource::Bytes { .. } | UploadSource::Picked { .. } => None,
    })
    .collect();
  let Ok(entries) = std::fs::read_dir(staging) else {
    return Ok(0);
  };
  let mut removed = 0;
  for entry in entries.flatten() {
    let path = entry.path();
    if entry.file_type().is_ok_and(|kind| kind.is_file()) && !referenced.contains(&path) {
      match std::fs::remove_file(&path) {
        Ok(()) => removed += 1,
        Err(error) => tracing::debug!(%error, "a stray staged upload copy could not be deleted"),
      }
    }
  }
  Ok(removed)
}

#[cfg(not(target_arch = "wasm32"))]
fn remove_staged(staging: &std::path::Path, source: &UploadSource) {
  let UploadSource::Path { path } = source else {
    return;
  };
  let path = std::path::Path::new(path);
  // Only the app's own copies; `..` can't lead out of the staging directory.
  let is_staged = path.starts_with(staging)
    && !path
      .components()
      .any(|part| part == std::path::Component::ParentDir);
  if is_staged && let Err(error) = std::fs::remove_file(path) {
    tracing::debug!(%error, "a staged upload copy could not be deleted");
  }
}

#[cfg(target_arch = "wasm32")]
fn remove_staged(_staging: &std::path::Path, _source: &UploadSource) {}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Drops the browser's picked files that no pending upload reads any more.
  pub(super) async fn sweep_picked_files(&mut self) {
    if !self.is_picked_sweep_due {
      return;
    }
    self.is_picked_sweep_due = false;
    let Ok(uploads) = records::list_json::<PendingUpload>(&self.store, Table::PendingUploads) else {
      return;
    };
    let referenced = uploads
      .iter()
      .flat_map(|upload| upload.files.iter())
      .filter_map(|file| match &file.source {
        UploadSource::Picked { handle } => Some(handle.clone()),
        _ => None,
      })
      .collect();
    crate::picked_files::forget_all_but(&referenced).await;
  }

  /// Deletes the app's staged plaintext copies of a finished upload (see
  /// [`crate::client::ClientSettings::maybe_upload_staging_dir`]).
  pub(super) fn remove_staged_copies(&mut self, upload: &PendingUpload) {
    if !is_finished(upload) {
      return;
    }
    if upload
      .files
      .iter()
      .any(|file| matches!(file.source, UploadSource::Picked { .. }))
    {
      self.is_picked_sweep_due = true;
    }
    let Some(staging) = &self.settings.maybe_upload_staging_dir else {
      return;
    };
    for file in &upload.files {
      remove_staged(staging, &file.source);
    }
  }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use rand_core::OsRng;

  use teamcraft_proto::ClientMessageId;

  use super::super::{PendingFile, UploadPurpose, save_pending_upload};

  #[test]
  fn only_staged_copies_are_deleted() {
    let root = std::env::temp_dir().join(format!(
      "teamcraft-staging-{}",
      rand_core::RngCore::next_u64(&mut OsRng)
    ));
    let staging = root.join("outgoing");
    std::fs::create_dir_all(&staging).unwrap();
    let staged = staging.join("copy.pdf");
    let original = root.join("original.pdf");
    std::fs::write(&staged, b"x").unwrap();
    std::fs::write(&original, b"x").unwrap();
    let escaping = format!("{}/../original.pdf", staging.display());

    for path in [
      &staged.display().to_string(),
      &original.display().to_string(),
      &escaping,
    ] {
      remove_staged(&staging, &UploadSource::Path { path: path.clone() });
    }
    assert!(!staged.exists());
    assert!(original.exists());
    std::fs::remove_dir_all(&root).unwrap();
  }

  #[test]
  fn the_sweep_keeps_copies_of_pending_uploads_only() {
    let staging = std::env::temp_dir().join(format!(
      "teamcraft-sweep-{}",
      rand_core::RngCore::next_u64(&mut OsRng)
    ));
    std::fs::create_dir_all(&staging).unwrap();
    let pending = staging.join("pending.pdf");
    let stray = staging.join("taken-out.pdf");
    std::fs::write(&pending, b"x").unwrap();
    std::fs::write(&stray, b"x").unwrap();
    let store = crate::store::MemoryStore::new();
    let upload = PendingUpload {
      conversation_id: teamcraft_proto::Id::from_snowflake(teamcraft_proto::Snowflake::new(1).unwrap()),
      client_message_id: ClientMessageId::from_bytes([1; 16]),
      files: vec![PendingFile::new(
        "pending.pdf".into(),
        "application/pdf".into(),
        UploadSource::Path {
          path: pending.display().to_string(),
        },
        1,
      )],
      purpose: UploadPurpose::Message,
    };
    save_pending_upload(&store, &upload).unwrap();

    assert_eq!(sweep_staged_copies(&store, &staging).unwrap(), 1);
    assert!(pending.exists(), "still to be uploaded");
    assert!(!stray.exists());
    assert_eq!(sweep_staged_copies(&store, &staging.join("missing")).unwrap(), 0);
    std::fs::remove_dir_all(&staging).unwrap();
  }
}
