//! The composer's files as its draft has them (#1220): what each picked file is to the core, and
//! what the files attached elsewhere show and send.

use teamcraft_client_api::actions::{FileSource, OutgoingFile};
use teamcraft_client_api::drafts::{DraftFileItem, DraftFileState};
use teamcraft_proto::ClientMessageId;

use super::{FileContent, PendingFile};
use crate::large_files;

/// What the core reads a file of the draft from, as it is attached (`None`: a large file that is
/// handed over first).
pub(super) fn draft_upload(file: &PendingFile) -> Option<OutgoingFile> {
  let source = match (&file.content, &file.maybe_staged) {
    (FileContent::Read(_) | FileContent::Large(_), Some(staged)) => staged.clone(),
    (FileContent::Read(bytes), None) if !large_files::stages_every_file() => FileSource::Bytes {
      bytes: bytes.to_vec(),
    },
    (FileContent::Read(_) | FileContent::Large(_), None) | (FileContent::Reading(_), _) => return None,
  };
  Some(OutgoingFile {
    file_name: file.name.clone(),
    media_type: file.media_type.clone(),
    source,
    maybe_thumbnail: file.maybe_thumbnail.clone(),
    maybe_duration_ms: file.maybe_duration_ms,
    maybe_waveform: None,
    maybe_draft_id: Some(file.draft_id.clone()),
    maybe_motion: None,
  })
}

/// A file attached on another device (or before this composer opened), sent from the draft.
pub(super) fn from_draft(item: &DraftFileItem) -> OutgoingFile {
  OutgoingFile {
    file_name: item.file_name.clone(),
    media_type: item.media_type.clone(),
    source: FileSource::Draft { id: item.id.clone() },
    maybe_thumbnail: None,
    maybe_duration_ms: None,
    maybe_waveform: None,
    maybe_draft_id: None,
    maybe_motion: None,
  }
}

/// Whether a draft's file goes out with the message: not one that failed or expired.
pub(super) fn is_sendable(item: &DraftFileItem) -> bool {
  matches!(
    item.state,
    DraftFileState::Ready | DraftFileState::Uploading | DraftFileState::OnThisDevice
  )
}

/// What a draft's file's chip says about it, for one that won't go out.
pub(super) fn status_key(state: &DraftFileState) -> Option<&'static str> {
  match state {
    DraftFileState::Failed | DraftFileState::Unknown => Some("composer-draft-file-failed"),
    DraftFileState::Expired => Some("composer-draft-file-expired"),
    DraftFileState::Ready | DraftFileState::Uploading | DraftFileState::OnThisDevice => None,
  }
}

/// A fresh ID for a file attached to the draft (the core's draft file IDs are of this form).
pub(super) fn new_draft_id() -> String {
  ClientMessageId::random().to_hex()
}
