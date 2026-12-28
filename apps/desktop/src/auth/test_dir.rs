//! A directory of one test below the system's temp dir, removed again.

use std::path::PathBuf;

pub struct TempDir(pub PathBuf);

impl TempDir {
  pub fn new(name: &str) -> Self {
    let directory = tempfile::Builder::new()
      .prefix(&format!("teamcraft-desktop-{name}-"))
      .tempdir()
      // A test without its directory can't go on.
      .unwrap();
    Self(directory.keep())
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}
