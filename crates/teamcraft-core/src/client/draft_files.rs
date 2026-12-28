//! Files of unsent drafts (#1220). A file attached to a draft goes up at once, announced as a
//! draft's file: the server holds it for the uploader and deletes it after
//! `draft_file_retention_days` unless it is sent. Once up, it moves into the encrypted account data
//! (e2ee.md §6.4) with its per-file key, so the user's other devices show it in the draft and send
//! it without uploading it again. Sending keeps it at the server; removing it deletes it there.
//!
//! A file waits on this device instead when the app attaches it to go up on send (phones, #1585),
//! the server holds no drafts' files (an older version) or the drafts already carry
//! [`MAX_DRAFT_FILES`](crate::account_data::MAX_DRAFT_FILES); it goes up with its message then.

#[cfg(feature = "ui")]
use teamcraft_client_api::drafts::DraftFileTravel;
use teamcraft_proto::{AttachmentId, ClientMessageId, ConversationId, ThreadId};

use super::Client;
#[cfg(feature = "ui")]
use super::files::save_pending_upload;
use super::files::{
  PendingFile, PendingUpload, UploadPurpose, announced_attachment, pending_upload, queue_abandon,
};
#[cfg(feature = "ui")]
use crate::account_data::MAX_DRAFT_FILES;
use crate::account_data::{AccountData, DraftFile, draft_files_budget};
use crate::api::ServerApi;
use crate::error::CoreError;
use crate::records;
use crate::store::{AttachmentRef, LocalStore, Table};

/// Account record: how long the server holds drafts' files, in days, as it published it in
/// `GET /me`; `None` for servers that hold none.
pub const SERVER_DRAFT_RETENTION_KEY: &str = "server_draft_file_retention_days";
/// Account record: the largest key bag the server stores, as it published it in `GET /me`.
pub const SERVER_KEY_BAG_LIMIT_KEY: &str = "server_max_key_bag_bytes";
/// File transfer record: IDs of drafts' files that messages took before their attachment reached
/// the core (the app's actions may arrive out of order), so a late attachment doesn't bring them
/// back into the draft.
const SENT_DRAFT_FILES_KEY: &str = "sent_draft_files";
/// A draft's file counts as expired this long before the server's hold would end by the attaching
/// device's clock: a device whose clock runs late, or a send that waits offline, doesn't count on a
/// file the server is about to delete.
pub const EXPIRY_LEEWAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How many such IDs are remembered: far more than files sent in the moment an action is in flight.
const MAX_SENT_DRAFT_FILES: usize = 64;

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// How long the server holds drafts' files, if it holds them at all.
  pub(crate) fn draft_file_retention_days(&self) -> Option<u32> {
    draft_file_retention_days(&self.store)
  }

  /// Keeps what the server published about drafts' files (`None`: it holds none) and the largest
  /// key bag it stores.
  pub(super) fn store_draft_limits(
    &self,
    maybe_days: Option<u32>,
    maybe_key_bag_limit: Option<u64>,
  ) -> Result<(), CoreError> {
    let recorded = records::get_json::<Option<u32>>(&self.store, Table::Account, SERVER_DRAFT_RETENTION_KEY)?;
    if recorded != Some(maybe_days) {
      records::put_json(
        &self.store,
        Table::Account,
        SERVER_DRAFT_RETENTION_KEY,
        &maybe_days,
      )?;
    }
    let recorded = records::get_json::<Option<u64>>(&self.store, Table::Account, SERVER_KEY_BAG_LIMIT_KEY)?;
    if recorded != Some(maybe_key_bag_limit) {
      records::put_json(
        &self.store,
        Table::Account,
        SERVER_KEY_BAG_LIMIT_KEY,
        &maybe_key_bag_limit,
      )?;
    }
    Ok(())
  }

  fn server_key_bag_limit(&self) -> Option<u64> {
    records::get_json::<Option<u64>>(&self.store, Table::Account, SERVER_KEY_BAG_LIMIT_KEY)
      .ok()
      .flatten()
      .flatten()
  }

  /// The server refuses the key bag as too large: the drafts' files give up their thumbnails, so
  /// the rest of the account data (keys, drafts' text, trust decisions) syncs again. Returns whether
  /// there were any.
  pub fn shed_draft_thumbnails(&mut self) -> Result<bool, CoreError> {
    let mut is_shed = false;
    self.update_account_data(|data, now| {
      is_shed = data.shed_draft_thumbnails(now);
      is_shed
    })?;
    Ok(is_shed)
  }

  /// A draft's file finished: one that is up moves into the account data and leaves the pending
  /// uploads. One that failed, or that can't travel (the drafts are full), stays here for the
  /// composer; one removed on another device meanwhile is given up at the server.
  pub(super) fn complete_draft_file(
    &mut self,
    upload: &PendingUpload,
    maybe_thread: Option<ThreadId>,
    added_at_ms: i64,
  ) -> Result<(), CoreError> {
    let Some(attachment) = upload.files.iter().find_map(|file| file.maybe_done.clone()) else {
      return Ok(());
    };
    // Removed on this device while it went up: not added back.
    if pending_upload(&self.store, upload.conversation_id, upload.client_message_id)?.is_none() {
      return queue_abandon(&self.store, attachment.attachment_id);
    }
    let id = upload.client_message_id.to_hex();
    let data = self.account_data();
    if data.has_left_draft(&id) {
      queue_abandon(&self.store, attachment.attachment_id)?;
      return self.forget_draft_upload(upload);
    }
    let file = DraftFile {
      conversation_id: upload.conversation_id,
      maybe_thread_id: maybe_thread,
      added_at_ms,
      attachment: attachment.clone(),
    };
    let budget = draft_files_budget(self.server_key_bag_limit());
    let mut is_added = false;
    self.update_account_data(|data, now| {
      is_added = data.add_draft_file(&id, file, now, budget);
      is_added
    })?;
    if !is_added {
      return Ok(());
    }
    // The thumbnail may be too large to travel; this device keeps the whole reference.
    records::put_json(&self.store, Table::FileTransfers, &local_key(&id), &attachment)?;
    self.forget_draft_upload(upload)
  }

  /// Takes the files a message sends out of their drafts on every device (#1220).
  #[cfg(feature = "ui")]
  pub(crate) fn take_draft_files(&mut self, ids: &[String]) -> Result<(), CoreError> {
    self.update_account_data(|data, now| {
      let mut is_changed = false;
      for id in ids {
        is_changed |= data.take_draft_file(id, now).is_some();
      }
      is_changed
    })?;
    for id in ids {
      self.store.delete(Table::FileTransfers, &local_key(id))?;
    }
    Ok(())
  }

  /// Removes an uploaded file from its draft on every device and gives it up at the server.
  #[cfg(feature = "ui")]
  pub(crate) fn remove_draft_file(&mut self, id: &str) -> Result<(), CoreError> {
    let mut maybe_removed = None;
    self.update_account_data(|data, now| {
      maybe_removed = data.take_draft_file(id, now);
      maybe_removed.is_some()
    })?;
    self.store.delete(Table::FileTransfers, &local_key(id))?;
    if let Some(removed) = maybe_removed {
      queue_abandon(&self.store, removed.attachment.attachment_id)?;
    }
    Ok(())
  }

  fn forget_draft_upload(&mut self, upload: &PendingUpload) -> Result<(), CoreError> {
    self.store.delete(
      Table::PendingUploads,
      &records::outbox_key(upload.conversation_id, upload.client_message_id),
    )?;
    Ok(())
  }
}

/// How long the server holds drafts' files, as this device last read it.
pub(crate) fn draft_file_retention_days(store: &impl LocalStore) -> Option<u32> {
  records::get_json::<Option<u32>>(store, Table::Account, SERVER_DRAFT_RETENTION_KEY)
    .ok()
    .flatten()
    .flatten()
}

/// Attaches `files` to the draft, each as its own pending upload under the ID the app chose (a
/// fresh one without). Files the app wants sent on send ([`DraftFileTravel::OnSend`]), and files
/// beyond what the drafts carry ([`MAX_DRAFT_FILES`], counting those still going up), stay on this
/// device. A file its message took already (the send reached the core first), one that left the
/// draft on another device meanwhile, or one the draft has (picked again after its message was
/// refused) is not attached again.
#[cfg(feature = "ui")]
pub fn attach_draft_files(
  store: &impl LocalStore,
  data: &AccountData,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  files: Vec<(Option<ClientMessageId>, PendingFile)>,
  travel: DraftFileTravel,
  now_ms: i64,
) -> Result<Vec<ClientMessageId>, CoreError> {
  let is_on_send = matches!(travel, DraftFileTravel::OnSend);
  let sent = sent_draft_files(store)?;
  let mut traveling = data.live_draft_files().count()
    + draft_uploads(store)?
      .iter()
      .filter(|upload| upload.is_traveling())
      .count();
  let mut ids = Vec::with_capacity(files.len());
  for (index, (maybe_id, file)) in files.into_iter().enumerate() {
    let id = maybe_id.unwrap_or_else(ClientMessageId::random);
    let hex = id.to_hex();
    if sent.contains(&hex)
      || data.draft_files.contains_key(&hex)
      || pending_upload(store, conversation, id)?.is_some()
    {
      continue;
    }
    let is_local = is_on_send || traveling >= MAX_DRAFT_FILES;
    traveling += usize::from(!is_local);
    let upload = PendingUpload {
      conversation_id: conversation,
      client_message_id: id,
      files: vec![file],
      purpose: UploadPurpose::Draft {
        maybe_thread,
        // Several files attached at once keep their order.
        added_at_ms: now_ms.saturating_add(i64::try_from(index).unwrap_or(i64::MAX)),
        is_local,
      },
    };
    save_pending_upload(store, &upload)?;
    ids.push(id);
  }
  Ok(ids)
}

/// Notes that a message took the draft's file `id` before its attachment reached the core.
pub fn note_sent_draft_file(store: &impl LocalStore, id: &str) -> Result<(), CoreError> {
  let mut sent = sent_draft_files(store)?;
  if !sent.iter().any(|known| known == id) {
    sent.push(id.to_owned());
    let excess = sent.len().saturating_sub(MAX_SENT_DRAFT_FILES);
    sent.drain(..excess);
    records::put_json(store, Table::FileTransfers, SENT_DRAFT_FILES_KEY, &sent)?;
  }
  Ok(())
}

fn sent_draft_files(store: &impl LocalStore) -> Result<Vec<String>, CoreError> {
  Ok(records::get_json(store, Table::FileTransfers, SENT_DRAFT_FILES_KEY)?.unwrap_or_default())
}

/// Where a draft's file is: still on this device (going up, failed or waiting for the send), or in
/// the account data.
pub enum DraftFileSource {
  Pending(PendingUpload),
  Uploaded {
    attachment: AttachmentRef,
    added_at_ms: i64,
  },
}

/// Finds a file of the draft of `conversation` (and `maybe_thread`) by its ID. The uploading
/// device's own copy of an uploaded one wins: its thumbnail may be too large to travel.
pub fn find_draft_file(
  store: &impl LocalStore,
  data: &AccountData,
  conversation: ConversationId,
  maybe_thread: Option<ThreadId>,
  id: &str,
) -> Result<Option<DraftFileSource>, CoreError> {
  if let Ok(client_message_id) = ClientMessageId::from_hex(id)
    && let Some(upload) = pending_upload(store, conversation, client_message_id)?
    && matches!(upload.purpose, UploadPurpose::Draft { maybe_thread: thread, .. } if thread == maybe_thread)
  {
    return Ok(Some(DraftFileSource::Pending(upload)));
  }
  let Some(entry) = data.draft_files.get(id).filter(|entry| !entry.is_removed) else {
    return Ok(None);
  };
  if entry.value.conversation_id != conversation || entry.value.maybe_thread_id != maybe_thread {
    return Ok(None);
  }
  let own = own_draft_file(store, id);
  Ok(Some(DraftFileSource::Uploaded {
    attachment: own.unwrap_or_else(|| entry.value.attachment.clone()),
    added_at_ms: entry.value.added_at_ms,
  }))
}

/// Whether the server has likely deleted a draft's file attached at `added_at_ms` by now: held for
/// `draft_file_retention_days` from its upload, less [`EXPIRY_LEEWAY_MS`] for the attaching
/// device's clock and a send that takes a while. `None`: the server holds none, nothing expires.
pub fn is_draft_file_expired(added_at_ms: i64, maybe_retention_days: Option<u32>, now_ms: i64) -> bool {
  let Some(days) = maybe_retention_days else {
    return false;
  };
  let held_ms = i64::from(days).saturating_mul(24 * 60 * 60 * 1000);
  now_ms
    >= added_at_ms
      .saturating_add(held_ms)
      .saturating_sub(EXPIRY_LEEWAY_MS)
}

/// Takes a draft's file that is still on this device out of the pending uploads and gives up what
/// the server has of it. Returns whether there was one.
pub fn remove_pending_draft_file(
  store: &impl LocalStore,
  conversation: ConversationId,
  id: &str,
) -> Result<bool, CoreError> {
  let Ok(client_message_id) = ClientMessageId::from_hex(id) else {
    return Ok(false);
  };
  let Some(upload) = pending_upload(store, conversation, client_message_id)? else {
    return Ok(false);
  };
  if upload.purpose.is_message() {
    return Ok(false);
  }
  for attachment in upload.files.iter().filter_map(file_attachment) {
    queue_abandon(store, attachment)?;
  }
  store.delete(
    Table::PendingUploads,
    &records::outbox_key(conversation, client_message_id),
  )?;
  Ok(true)
}

/// The pending uploads of drafts' files, of all conversations.
pub fn draft_uploads(store: &impl LocalStore) -> Result<Vec<PendingUpload>, CoreError> {
  Ok(
    records::list_json::<PendingUpload>(store, Table::PendingUploads)?
      .into_iter()
      .filter(|upload| !upload.purpose.is_message())
      .collect(),
  )
}

/// The attachment the server has for a pending file: announced, or up already.
pub(super) fn file_attachment(file: &PendingFile) -> Option<AttachmentId> {
  file
    .maybe_done
    .as_ref()
    .map(|done| done.attachment_id)
    .or_else(|| announced_attachment(file))
}

/// The uploading device's own copy of an uploaded draft's file, with its whole thumbnail.
pub fn own_draft_file(store: &impl LocalStore, id: &str) -> Option<AttachmentRef> {
  records::get_json(store, Table::FileTransfers, &local_key(id))
    .ok()
    .flatten()
}

fn local_key(id: &str) -> String {
  format!("draft_file/{id}")
}

impl PendingUpload {
  /// Whether this draft's file travels to the user's other devices once up.
  pub fn is_traveling(&self) -> bool {
    matches!(self.purpose, UploadPurpose::Draft { is_local: false, .. })
  }
}
