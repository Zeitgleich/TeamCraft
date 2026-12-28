//! The server's limits on attachments, motion parts and polls, as last learned.

use teamcraft_crypto::attachment::{DEFAULT_CHUNK_SIZE, encrypted_len};

use crate::api::ServerApi;
use crate::client::Client;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Whether the file is too large: its encrypted size against the limit the server published
  /// (the plain size against the default for servers that don't), and its plain size against the
  /// host's own cap, if it set one.
  pub(in crate::client) fn is_too_large(&self, size_bytes: u64) -> bool {
    let is_over_server = match self.server_attachment_limit() {
      Some(limit) => encrypted_len(size_bytes, DEFAULT_CHUNK_SIZE) > limit,
      None => size_bytes > crate::client::DEFAULT_MAX_UPLOAD_BYTES,
    };
    is_over_server || self.settings.max_upload_bytes.is_some_and(|cap| size_bytes > cap)
  }

  /// The attachment limit the server published, if it does.
  fn server_attachment_limit(&self) -> Option<u64> {
    records::get_json::<Option<u64>>(
      &self.store,
      Table::Account,
      crate::client::SERVER_ATTACHMENT_LIMIT_KEY,
    )
    .ok()
    .flatten()
    .flatten()
  }

  /// Keeps the attachment limit the server published (`None`: it doesn't, as older servers).
  pub(in crate::client) fn store_attachment_limit(&self, maybe_limit: Option<u64>) -> Result<(), CoreError> {
    let recorded = records::get_json::<Option<u64>>(
      &self.store,
      Table::Account,
      crate::client::SERVER_ATTACHMENT_LIMIT_KEY,
    )?;
    if recorded != Some(maybe_limit) {
      records::put_json(
        &self.store,
        Table::Account,
        crate::client::SERVER_ATTACHMENT_LIMIT_KEY,
        &maybe_limit,
      )?;
    }
    Ok(())
  }

  /// Keeps the motion limits the server published (issue #2181; `None`: it doesn't, as older
  /// servers).
  pub(in crate::client) fn store_motion_limits(
    &self,
    maybe_limits: Option<teamcraft_proto::MotionLimits>,
  ) -> Result<(), CoreError> {
    let recorded = records::get_json::<Option<teamcraft_proto::MotionLimits>>(
      &self.store,
      Table::Account,
      crate::client::MOTION_LIMITS_KEY,
    )?;
    if recorded != Some(maybe_limits) {
      records::put_json(
        &self.store,
        Table::Account,
        crate::client::MOTION_LIMITS_KEY,
        &maybe_limits,
      )?;
    }
    Ok(())
  }

  /// Keeps the poll limits the server published (`None`: it doesn't, as older servers).
  pub(in crate::client) fn store_poll_limits(
    &self,
    maybe_limits: Option<teamcraft_proto::PollLimits>,
  ) -> Result<(), CoreError> {
    let recorded = records::get_json::<Option<teamcraft_proto::PollLimits>>(
      &self.store,
      Table::Account,
      crate::client::POLL_LIMITS_KEY,
    )?;
    if recorded != Some(maybe_limits) {
      records::put_json(
        &self.store,
        Table::Account,
        crate::client::POLL_LIMITS_KEY,
        &maybe_limits,
      )?;
    }
    Ok(())
  }

  /// Reads the server's attachment limit and whether it holds drafts' files again (a full sync
  /// does), from the first reads when they have it: one more round trip there costs every start.
  pub(in crate::client) async fn refresh_attachment_limit(&mut self) -> Result<(), CoreError> {
    let me = match self.read_ahead.me.take() {
      Some(read) => read?,
      None => self.api.me().await?,
    };
    self.store_draft_limits(me.maybe_draft_file_retention_days, me.maybe_max_key_bag_bytes)?;
    self.store_poll_limits(me.maybe_poll_limits)?;
    self.store_motion_limits(me.maybe_motion_limits)?;
    self.store_attachment_limit(me.maybe_max_attachment_bytes)
  }
}
