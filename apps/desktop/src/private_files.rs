//! Folders and files only this user may read, for decrypted content that has to be on disk for a
//! while: staged uploads, recordings, a video for the system's player.

use std::fs::{File, OpenOptions};
use std::path::Path;

/// Creates `folder` for this user alone (unix: 0700, also when it was there with more).
#[cfg(unix)]
pub fn create_private_dir(folder: &Path) -> std::io::Result<()> {
  use std::fs::{DirBuilder, Permissions, set_permissions};
  use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

  DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
  set_permissions(folder, Permissions::from_mode(0o700))
}

/// Creates `folder`; its place in the user's profile keeps other users out.
#[cfg(not(unix))]
pub fn create_private_dir(folder: &Path) -> std::io::Result<()> {
  std::fs::create_dir_all(folder)
}

/// A new (or emptied) file only this user may read (unix: 0600).
pub fn create_private_file(path: &Path) -> std::io::Result<File> {
  let mut options = OpenOptions::new();
  options.write(true).create(true).truncate(true);
  #[cfg(unix)]
  std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
  options.open(path)
}
