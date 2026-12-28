//! The composer's files as its draft has them (#1220): what each picked file is to the core, and
//! what the files attached elsewhere show and send, and which picked files left it elsewhere.

use teamcraft_client_api::actions::{FileSource, OutgoingFile};
use teamcraft_client_api::drafts::{DraftFileItem, DraftFileState};
use teamcraft_proto::ClientMessageId;

use super::files::{FileContent, PendingFile};
use crate::large_files;

/// Which of the composer's picked files the draft has listed, to tell a file removed or sent on
/// another device from one that hasn't reached the draft yet (#2821). A file the draft never listed
/// (being read, handed over or attached) stays; one it listed and no longer has left it.
#[derive(Debug, Default)]
pub(super) struct DraftListing {
  listed: Vec<String>,
  left: Vec<String>,
}

impl DraftListing {
  /// Compares the picked files with the draft as the core has it, and returns those that left it.
  /// `maybe_held` is one the user is working on (the picture editor): it stays until that is over.
  pub(super) fn take_left(
    &mut self,
    picked: &[String],
    draft: &[DraftFileItem],
    maybe_held: Option<&str>,
  ) -> Vec<String> {
    let is_in_draft = |id: &String| draft.iter().any(|item| &item.id == id);
    self.listed.retain(|id| picked.contains(id));
    let newly_listed: Vec<String> = picked
      .iter()
      .filter(|id| is_in_draft(id) && !self.listed.contains(id))
      .cloned()
      .collect();
    self.listed.extend(newly_listed);
    let (left, listed): (Vec<String>, Vec<String>) = std::mem::take(&mut self.listed)
      .into_iter()
      .partition(|id| !is_in_draft(id) && maybe_held != Some(id.as_str()));
    self.listed = listed;
    self.left.extend(left.iter().cloned());
    left
  }

  /// Whether the file left the draft elsewhere: taking its chip away removes nothing.
  pub(super) fn has_left(&self, id: &str) -> bool {
    self.left.iter().any(|known| known == id)
  }
}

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

#[cfg(test)]
mod tests {
  use super::*;

  mod draft_listing {
    use super::*;

    #[test]
    fn a_file_removed_elsewhere_leaves_the_composer() {
      let mut listing = DraftListing::default();
      assert!(
        listing
          .take_left(&ids(&["a", "b"]), &draft(&["a", "b"]), None)
          .is_empty()
      );
      assert_eq!(
        listing.take_left(&ids(&["a", "b"]), &draft(&["b"]), None),
        ids(&["a"])
      );
      assert!(listing.has_left("a"));
      assert!(!listing.has_left("b"));
    }

    #[test]
    fn removing_the_last_file_empties_the_composer() {
      let mut listing = DraftListing::default();
      listing.take_left(&ids(&["a"]), &draft(&["a"]), None);
      assert_eq!(listing.take_left(&ids(&["a"]), &[], None), ids(&["a"]));
    }

    #[test]
    fn a_file_added_here_meanwhile_stays() {
      let mut listing = DraftListing::default();
      listing.take_left(&ids(&["a"]), &draft(&["a"]), None);
      // "new" is still being read or attached: the draft never listed it.
      assert_eq!(listing.take_left(&ids(&["a", "new"]), &[], None), ids(&["a"]));
      // It reaches the draft, and only then can leave it.
      assert!(
        listing
          .take_left(&ids(&["new"]), &draft(&["new"]), None)
          .is_empty()
      );
      assert_eq!(listing.take_left(&ids(&["new"]), &[], None), ids(&["new"]));
    }

    #[test]
    fn a_file_removed_here_is_not_reported_as_left() {
      let mut listing = DraftListing::default();
      listing.take_left(&ids(&["a"]), &draft(&["a"]), None);
      assert!(listing.take_left(&[], &[], None).is_empty());
      assert!(!listing.has_left("a"));
    }

    #[test]
    fn a_file_in_the_picture_editor_stays_until_it_is_closed() {
      let mut listing = DraftListing::default();
      listing.take_left(&ids(&["a"]), &draft(&["a"]), None);
      assert!(listing.take_left(&ids(&["a"]), &[], Some("a")).is_empty());
      assert_eq!(listing.take_left(&ids(&["a"]), &[], None), ids(&["a"]));
    }
  }

  fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
  }

  fn draft(names: &[&str]) -> Vec<DraftFileItem> {
    names
      .iter()
      .map(|name| DraftFileItem {
        id: (*name).to_owned(),
        file_name: format!("{name}.txt"),
        media_type: "text/plain".into(),
        size_bytes: 1,
        maybe_thumbnail: None,
        state: DraftFileState::Ready,
      })
      .collect()
  }
}
