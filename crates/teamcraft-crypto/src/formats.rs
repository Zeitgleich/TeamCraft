//! The versions of the data formats clients write for each other, and the oldest app release that
//! reads them all (#2707).
//!
//! A client that meets a format newer than it reads can't do its work (a web client of 1.0.47 met
//! key bag version 3 and never connected). The server therefore tells clients below
//! [`MINIMUM_CLIENT_VERSION`] to update (`GET /api/v1/client-compatibility`, docs/updates.md), and
//! that floor follows the formats: raising a format's version without raising its entry here, and
//! the floor with it, fails this module's tests.

/// The oldest app release that reads every format of [`WRITTEN_FORMATS`]: the newest
/// `since_release` among them.
pub const MINIMUM_CLIENT_VERSION: &str = "1.0.49";

/// Every format a client writes and another client reads, at its current version, with the first
/// release that reads that version. A version 1 format reads since 1.0.0: a release before the
/// feature doesn't look at it.
pub const WRITTEN_FORMATS: &[WrittenFormat] = &[
  WrittenFormat::new("key bag", 3, "1.0.49"),
  WrittenFormat::new("encrypted key bag", 2, "1.0.0"),
  WrittenFormat::new("encrypted message", 2, "1.0.0"),
  WrittenFormat::new("membership change", 2, "1.0.0"),
  WrittenFormat::new("device certificate", 1, "1.0.0"),
  WrittenFormat::new("device list", 1, "1.0.0"),
  WrittenFormat::new("meeting admitters", 1, "1.0.0"),
  WrittenFormat::new("meeting invitees", 2, "1.0.32"),
  WrittenFormat::new("recording notice", 2, "1.0.44"),
  WrittenFormat::new("recording consent", 1, "1.0.0"),
  WrittenFormat::new("sealed content keys", 2, "1.0.3"),
  WrittenFormat::new("calendar object", 1, "1.0.0"),
  WrittenFormat::new("team calendar anchor", 2, "1.0.49"),
  WrittenFormat::new("attachment", 1, "1.0.0"),
  WrittenFormat::new("wrapped backup key", 1, "1.0.0"),
];

/// One format of [`WRITTEN_FORMATS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrittenFormat {
  pub name: &'static str,
  pub version: u8,
  /// The first release that reads `version`.
  pub since_release: &'static str,
}

impl WrittenFormat {
  const fn new(name: &'static str, version: u8, since_release: &'static str) -> Self {
    Self {
      name,
      version,
      since_release,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_format_is_listed_at_the_version_this_release_writes() {
    let current = [
      ("key bag", crate::key_bag::KEY_BAG_VERSION),
      ("encrypted key bag", crate::key_bag::ENCRYPTED_KEY_BAG_VERSION),
      ("encrypted message", crate::message::ENCRYPTED_MESSAGE_VERSION),
      ("membership change", crate::membership::MEMBERSHIP_CHANGE_VERSION),
      ("device certificate", crate::identity::DEVICE_CERTIFICATE_VERSION),
      ("device list", crate::device_list::DEVICE_LIST_VERSION),
      (
        "meeting admitters",
        crate::meeting_admitters::MEETING_ADMITTERS_VERSION,
      ),
      (
        "meeting invitees",
        crate::meeting_admitters::MEETING_INVITEES_VERSION,
      ),
      (
        "recording notice",
        crate::call_recording::RECORDING_NOTICE_VERSION,
      ),
      (
        "recording consent",
        crate::call_recording::RECORDING_CONSENT_VERSION,
      ),
      ("sealed content keys", crate::mls::SEALED_CONTENT_KEYS_VERSION),
      ("calendar object", crate::calendar::CALENDAR_OBJECT_VERSION),
      ("team calendar anchor", crate::calendar::ANCHOR_FORMAT),
      ("attachment", crate::attachment::ATTACHMENT_VERSION),
      ("wrapped backup key", crate::backup::WRAPPED_BACKUP_KEY_VERSION),
    ];
    assert_eq!(current.len(), WRITTEN_FORMATS.len());
    for (name, version) in current {
      let listed = WRITTEN_FORMATS
        .iter()
        .find(|format| format.name == name)
        .unwrap_or_else(|| panic!("{name} is not in WRITTEN_FORMATS"));
      assert_eq!(
        listed.version, version,
        "{name} is written at version {version}: list it with the release that first reads it, \
         and raise MINIMUM_CLIENT_VERSION to that release"
      );
    }
  }

  #[test]
  fn the_minimum_client_version_reads_every_format() {
    let parse = |text: &str| -> (u64, u64, u64) {
      let mut parts = text
        .split('.')
        .map(|part| part.parse::<u64>().expect("a release number"));
      (
        parts.next().expect("major"),
        parts.next().expect("minor"),
        parts.next().expect("patch"),
      )
    };
    let newest = WRITTEN_FORMATS
      .iter()
      .map(|format| parse(format.since_release))
      .max()
      .expect("formats are listed");
    assert_eq!(parse(MINIMUM_CLIENT_VERSION), newest);
  }

  #[test]
  fn only_a_newer_version_asks_for_an_update() {
    use crate::key_bag::KeyBagError;
    use crate::message::MessageError;
    assert!(KeyBagError::UnsupportedVersion(4).is_from_newer_version());
    assert!(!KeyBagError::UnsupportedVersion(0).is_from_newer_version());
    assert!(!KeyBagError::DecryptionFailed.is_from_newer_version());
    assert!(MessageError::UnsupportedVersion(3).is_from_newer_version());
    // Version 1 messages are refused as too old, not too new.
    assert!(!MessageError::UnsupportedVersion(1).is_from_newer_version());
  }
}
