//! The fake server's attachments, blobs, backgrounds, custom emoji and stickers.

use std::collections::BTreeMap;

use teamcraft_proto::{
  AttachmentDownloadResponse, AttachmentId, AttachmentPartUrlResponse, AttachmentResponse,
  BackgroundDownloadResponse, BackgroundId, CompleteMultipartAttachmentRequest, CreateAttachmentRequest,
  CreateAttachmentResponse, CreateBackgroundUploadRequest, CreateBackgroundUploadResponse,
  CreateMultipartAttachmentResponse, CreateOrgBackgroundUploadRequest, CreateOrgBackgroundUploadResponse,
  CreateShareLinkRequest, ErrorCode, GatewayEvent, Id, ListShareLinksResponse, OrgBackgroundDownloadResponse,
  OrgBackgroundId, PresignAttachmentPartRequest, ShareLinkResponse, Snowflake, UnixMillis, UserId,
};

use super::{
  BACKGROUND_SCHEME, BLOB_SCHEME, CUSTOM_EMOJI_SCHEME, FAKE_MIN_PART_BYTES, FakeAttachment, FakeBackground,
  FakePart, FakeServer, FakeServerApi, ORG_BACKGROUND_SCHEME, PART_SCHEME, STICKER_PICTURE_SCHEME, State,
};
use crate::api::{ApiError, ServerApi};

impl FakeServer {
  /// Replaces a stored organization background, as a compromised server could.
  pub fn swap_org_background(&self, id: OrgBackgroundId, picture: Vec<u8>) {
    if let Some(entry) = self.lock().org_backgrounds.get_mut(&id) {
      entry.size_bytes = picture.len() as u64;
      entry.maybe_blob = Some(picture);
    }
  }

  /// Refuses attachments larger than `limit` bytes, like the server's `max_attachment_bytes`.
  /// While set, this user's blob uploads fail like a refused request; the REST API still answers.
  pub fn refuse_blob_uploads(&self, user: UserId, is_refused: bool) {
    let mut state = self.lock();
    if is_refused {
      state.blob_refused_users.insert(user);
    } else {
      state.blob_refused_users.remove(&user);
    }
  }

  /// The expiry named for upload URLs from now on (by default they never expire).
  pub fn set_upload_urls_expire_at(&self, at_ms: i64) {
    self.lock().maybe_upload_urls_expire_at_ms = Some(at_ms);
  }

  /// Attachments announced so far, finished or not.
  pub fn attachment_count(&self) -> usize {
    self.lock().attachments.len()
  }

  /// Parts stored by uploads in parts so far (a part sent again counts again).
  pub fn part_upload_count(&self) -> u64 {
    self.lock().part_uploads
  }

  /// Unfinished uploads the clients gave up, in order.
  pub fn abandoned_attachments(&self) -> Vec<AttachmentId> {
    self.lock().abandoned_attachments.clone()
  }

  /// Drafts' files the clients kept as they sent them, in order.
  pub fn kept_attachments(&self) -> Vec<AttachmentId> {
    self.lock().kept_attachments.clone()
  }

  /// Every attachment the server has, in the order of their IDs.
  pub fn attachment_ids(&self) -> Vec<AttachmentId> {
    let mut ids: Vec<AttachmentId> = self.lock().attachments.keys().copied().collect();
    ids.sort();
    ids
  }

  /// While set, keeping a draft's file fails with a server error (500).
  pub fn fail_keeps(&self, is_failing: bool) {
    self.lock().is_failing_keeps = is_failing;
  }

  /// Whether the server holds the attachment as an unsent draft's file.
  pub fn is_held(&self, attachment: AttachmentId) -> bool {
    self
      .lock()
      .attachments
      .get(&attachment)
      .is_some_and(|entry| entry.is_held)
  }

  /// Removes an attachment as the server's sweeper does with a draft's file not sent in time.
  pub fn sweep_attachment(&self, attachment: AttachmentId) {
    self.lock().attachments.remove(&attachment);
  }

  /// While set, uploads in parts keep only the parts' sizes: a test of a large file then measures
  /// the client's memory, not the fake storage's.
  pub fn discard_parts(&self, is_discarding: bool) {
    self.lock().is_discarding_parts = is_discarding;
  }

  /// Publishes the motion limits of Live Photos (issue #2181), as a current server does.
  pub fn set_motion_limits(&self, limits: teamcraft_proto::MotionLimits) {
    self.lock().maybe_motion_limits = Some(limits);
  }

  pub fn set_max_attachment_bytes(&self, limit: u64) {
    self.lock().maybe_max_attachment_bytes = Some(limit);
  }

  /// Publishes how long drafts' files are held, as a server that holds them does (#1220).
  pub fn set_draft_file_retention_days(&self, days: u32) {
    self.lock().maybe_draft_file_retention_days = Some(days);
  }

  /// What the public download page of a share link serves: the ciphertext, no account needed.
  pub fn shared_blob(&self, share_id: &str) -> Option<Vec<u8>> {
    let state = self.lock();
    if state.revoked_share_links.contains(share_id) {
      return None;
    }
    let attachment = state.share_links.get(share_id)?;
    state.attachments.get(attachment)?.maybe_blob.clone()
  }

  /// A share link revoked behind the client's back (an admin, another device).
  pub fn revoke_shared_link(&self, share_id: &str) {
    self.lock().revoked_share_links.insert(share_id.to_owned());
  }

  /// The next ranged blob download breaks with a network error after `bytes` bytes, as a dropped
  /// connection would; several calls cut several downloads in turn.
  pub fn cut_next_download_after(&self, bytes: u64) {
    self.lock().download_cuts.push_back(bytes);
  }

  /// Ranged downloads answer the whole blob from its start, like a storage that ignores `Range`.
  pub fn ignore_download_ranges(&self, is_ignoring: bool) {
    self.lock().ignores_ranges = is_ignoring;
  }

  /// The offsets ranged downloads asked for so far, in order.
  pub fn download_starts(&self) -> Vec<u64> {
    self.lock().download_starts.clone()
  }

  /// The ranges read for streaming playback so far, in order.
  pub fn download_ranges(&self) -> Vec<(u64, u64)> {
    self.lock().download_ranges.clone()
  }

  /// Flips a byte in every stored blob, as a malicious storage backend could.
  pub fn tamper_blobs(&self) {
    for attachment in self.lock().attachments.values_mut() {
      if let Some(byte) = attachment.maybe_blob.as_mut().and_then(|blob| blob.last_mut()) {
        *byte ^= 1;
      }
    }
  }

  /// The mention lists the server stored (plaintext metadata, e2ee.md §4.4).
  pub fn stored_mentions(&self) -> Vec<Vec<UserId>> {
    let state = self.lock();
    state
      .conversations
      .values()
      .flat_map(|conversation| {
        conversation
          .messages
          .iter()
          .map(|message| message.mentioned_user_ids.clone())
      })
      .collect()
  }

  /// Every blob in object storage, to check that nothing readable is uploaded.
  pub fn stored_blobs(&self) -> Vec<Vec<u8>> {
    self
      .lock()
      .attachments
      .values()
      .filter_map(|attachment| attachment.maybe_blob.clone())
      .collect()
  }
}

impl FakeServerApi {
  pub(super) async fn answer_list_custom_emoji(
    &self,
  ) -> Result<teamcraft_proto::ListCustomEmojiResponse, ApiError> {
    self.with(|state, _| {
      let mut emoji: Vec<teamcraft_proto::CustomEmojiResponse> = state
        .custom_emoji
        .values()
        .map(|(emoji, _)| emoji.clone())
        .collect();
      emoji.sort_by(|a, b| a.shortcode.cmp(&b.shortcode));
      Ok(teamcraft_proto::ListCustomEmojiResponse {
        emoji,
        limits: teamcraft_proto::CustomEmojiLimits::default(),
      })
    })
  }

  pub(super) async fn answer_create_custom_emoji(
    &self,
    request: &teamcraft_proto::CreateCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let limits = teamcraft_proto::CustomEmojiLimits::default();
      let picture = teamcraft_proto::inspect_custom_emoji_picture(
        request.picture.as_slice(),
        limits.max_bytes,
        limits.max_side_px,
      )
      .map_err(|error| ApiError::status(400, ErrorCode::InvalidRequest, error.to_string()))?;
      let document: teamcraft_proto::CustomEmojiDocument =
        serde_json::from_slice(request.signed.payload.as_slice())
          .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "unreadable document"))?;
      if state
        .custom_emoji
        .values()
        .any(|(emoji, _)| emoji.shortcode == document.shortcode)
      {
        return Err(ApiError::status(409, ErrorCode::CustomEmojiNameTaken, "taken"));
      }
      let id: teamcraft_proto::CustomEmojiId = state.next_id();
      let response = teamcraft_proto::CustomEmojiResponse {
        id,
        shortcode: document.shortcode,
        sha256: document.sha256,
        format: picture.format,
        size_bytes: request.picture.as_slice().len() as u64,
        width: picture.width,
        height: picture.height,
        maybe_created_by: Some(user),
        created_at: UnixMillis(0),
        signed: request.signed.clone(),
      };
      state
        .custom_emoji
        .insert(id, (response.clone(), request.picture.as_slice().to_vec()));
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::CustomEmojiUpdate);
      Ok(response)
    })
  }

  pub(super) async fn answer_rename_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
    request: &teamcraft_proto::RenameCustomEmojiRequest,
  ) -> Result<teamcraft_proto::CustomEmojiResponse, ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let document: teamcraft_proto::CustomEmojiDocument =
        serde_json::from_slice(request.signed.payload.as_slice())
          .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "unreadable document"))?;
      let (entry, _) = state
        .custom_emoji
        .get_mut(&emoji)
        .ok_or_else(|| ApiError::status(404, ErrorCode::CustomEmojiNotFound, "unknown"))?;
      entry.shortcode = document.shortcode;
      entry.signed = request.signed.clone();
      let renamed = entry.clone();
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::CustomEmojiUpdate);
      Ok(renamed)
    })
  }

  pub(super) async fn answer_delete_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> Result<(), ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      state
        .custom_emoji
        .remove(&emoji)
        .ok_or_else(|| ApiError::status(404, ErrorCode::CustomEmojiNotFound, "unknown"))?;
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::CustomEmojiUpdate);
      Ok(())
    })
  }

  pub(super) async fn answer_download_custom_emoji(
    &self,
    emoji: teamcraft_proto::CustomEmojiId,
  ) -> Result<teamcraft_proto::CustomEmojiDownloadResponse, ApiError> {
    self.with(|state, _| {
      let (entry, _) = state
        .custom_emoji
        .get(&emoji)
        .ok_or_else(|| ApiError::status(404, ErrorCode::CustomEmojiNotFound, "unknown"))?;
      Ok(teamcraft_proto::CustomEmojiDownloadResponse {
        download_url: format!("{CUSTOM_EMOJI_SCHEME}{emoji}"),
        size_bytes: entry.size_bytes,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_list_sticker_packs(
    &self,
  ) -> Result<teamcraft_proto::ListStickerPacksResponse, ApiError> {
    self.with(|state, _| {
      Ok(teamcraft_proto::ListStickerPacksResponse {
        packs: state.sticker_packs.clone(),
        limits: teamcraft_proto::StickerLimits::default(),
      })
    })
  }

  pub(super) async fn answer_upload_sticker_picture(
    &self,
    request: &teamcraft_proto::UploadStickerPictureRequest,
  ) -> Result<teamcraft_proto::StickerPictureResponse, ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let limits = teamcraft_proto::StickerLimits::default();
      let bytes = request.picture.as_slice();
      let picture =
        teamcraft_proto::inspect_custom_emoji_picture(bytes, limits.max_bytes, limits.max_side_px)
          .map_err(|error| ApiError::status(400, ErrorCode::InvalidRequest, error.to_string()))?;
      let sha256 =
        teamcraft_proto::CustomEmojiHash::from_bytes(teamcraft_crypto::attachment::content_sha256(bytes));
      state.sticker_pictures.insert(sha256, bytes.to_vec());
      Ok(teamcraft_proto::StickerPictureResponse {
        sha256,
        format: picture.format,
        size_bytes: bytes.len() as u64,
        width: picture.width,
        height: picture.height,
      })
    })
  }

  pub(super) async fn answer_save_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
    request: &teamcraft_proto::SaveStickerPackRequest,
  ) -> Result<teamcraft_proto::StickerPackResponse, ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let document: teamcraft_proto::StickerPackDocument =
        serde_json::from_slice(request.signed.payload.as_slice())
          .map_err(|_| ApiError::status(400, ErrorCode::InvalidRequest, "unreadable document"))?;
      if document.pack != pack
        || document
          .stickers
          .iter()
          .any(|sticker| !state.sticker_pictures.contains_key(&sticker.sha256))
      {
        return Err(ApiError::status(400, ErrorCode::InvalidRequest, "bad pack"));
      }
      let response = teamcraft_proto::StickerPackResponse {
        pack,
        version: document.version,
        name: document.name,
        maybe_updated_by: Some(user),
        updated_at: UnixMillis(0),
        signed: request.signed.clone(),
      };
      match state.sticker_packs.iter_mut().find(|known| known.pack == pack) {
        Some(known) if known.version >= response.version => {
          return Err(ApiError::status(409, ErrorCode::StickerPackStale, "stale"));
        },
        Some(known) => *known = response.clone(),
        None => state.sticker_packs.push(response.clone()),
      }
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::StickerPacksUpdate);
      Ok(response)
    })
  }

  pub(super) async fn answer_delete_sticker_pack(
    &self,
    pack: teamcraft_proto::StickerPackKey,
  ) -> Result<(), ApiError> {
    self.with(|state, user| {
      if !state.admins.contains(&user) {
        return Err(ApiError::status(403, ErrorCode::Forbidden, "admins only"));
      }
      let before = state.sticker_packs.len();
      state.sticker_packs.retain(|known| known.pack != pack);
      if state.sticker_packs.len() == before {
        return Err(ApiError::status(404, ErrorCode::StickerPackNotFound, "unknown"));
      }
      let everyone: Vec<UserId> = state.users.keys().copied().collect();
      state.publish(everyone, &GatewayEvent::StickerPacksUpdate);
      Ok(())
    })
  }

  pub(super) async fn answer_download_sticker_picture(
    &self,
    sha256: teamcraft_proto::CustomEmojiHash,
  ) -> Result<teamcraft_proto::StickerPictureDownloadResponse, ApiError> {
    self.with(|state, _| {
      let picture = state
        .sticker_pictures
        .get(&sha256)
        .ok_or_else(|| ApiError::status(404, ErrorCode::StickerPackNotFound, "unknown"))?;
      Ok(teamcraft_proto::StickerPictureDownloadResponse {
        download_url: format!("{STICKER_PICTURE_SCHEME}{sha256}"),
        size_bytes: picture.len() as u64,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_create_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateAttachmentResponse, ApiError> {
    self.with(|state, me| {
      state.member_conversation(request.conversation_id, me)?;
      if state
        .maybe_max_attachment_bytes
        .is_some_and(|limit| request.size_bytes > limit)
      {
        return Err(ApiError::status(
          413,
          ErrorCode::PayloadTooLarge,
          "attachment too large",
        ));
      }
      let id: AttachmentId = state.next_id();
      state.attachments.insert(
        id,
        FakeAttachment {
          conversation: request.conversation_id,
          size_bytes: request.size_bytes,
          maybe_blob: None,
          is_complete: false,
          maybe_parts: None,
          is_held: request.is_draft,
        },
      );
      Ok(CreateAttachmentResponse {
        id,
        upload_url: format!("{BLOB_SCHEME}{id}"),
        expires_at: UnixMillis(state.maybe_upload_urls_expire_at_ms.unwrap_or(i64::MAX)),
      })
    })
  }

  pub(super) async fn answer_create_share_link(
    &self,
    attachment: AttachmentId,
    request: &CreateShareLinkRequest,
  ) -> Result<ShareLinkResponse, ApiError> {
    self.with(|state, me| {
      let conversation = state
        .attachments
        .get(&attachment)
        .filter(|stored| stored.is_complete)
        .map(|stored| stored.conversation)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "no such attachment"))?;
      state.member_conversation(conversation, me)?;
      let share_id = format!("share{}", state.next_id::<AttachmentId>());
      state.share_links.insert(share_id.clone(), attachment);
      Ok(ShareLinkResponse {
        maybe_url: Some(format!("https://chat.example.com/f/{share_id}")),
        id: share_id,
        attachment_id: attachment,
        created_at: UnixMillis(0),
        expires_at: request.maybe_expires_at.unwrap_or(UnixMillis(i64::MAX)),
        maybe_max_downloads: request.maybe_max_downloads,
        is_password_protected: request.is_password_protected,
        download_count: 0,
        maybe_last_downloaded_at: None,
        is_revoked: false,
      })
    })
  }

  pub(super) async fn answer_revoke_share_link(&self, share_id: &str) -> Result<(), ApiError> {
    self.with(|state, _| {
      if !state.share_links.contains_key(share_id) {
        return Err(ApiError::status(
          404,
          ErrorCode::AttachmentNotFound,
          "no such link",
        ));
      }
      if !state.revoked_share_links.insert(share_id.to_owned()) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "the link was revoked already",
        ));
      }
      Ok(())
    })
  }

  pub(super) async fn answer_list_share_links(&self) -> Result<ListShareLinksResponse, ApiError> {
    self.with(|state, _| {
      let mut links: Vec<ShareLinkResponse> = state
        .share_links
        .iter()
        .map(|(id, attachment)| ShareLinkResponse {
          maybe_url: Some(format!("https://chat.example.com/f/{id}")),
          id: id.clone(),
          attachment_id: *attachment,
          created_at: UnixMillis(0),
          expires_at: UnixMillis(i64::MAX),
          maybe_max_downloads: None,
          is_password_protected: false,
          download_count: 0,
          maybe_last_downloaded_at: None,
          is_revoked: state.revoked_share_links.contains(id),
        })
        .collect();
      links.sort_by(|a, b| a.id.cmp(&b.id));
      Ok(ListShareLinksResponse { links })
    })
  }

  pub(super) async fn answer_complete_attachment(
    &self,
    attachment: AttachmentId,
  ) -> Result<AttachmentResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .attachments
        .get_mut(&attachment)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "unknown"))?;
      if entry.maybe_blob.as_ref().map(|blob| blob.len() as u64) != Some(entry.size_bytes) {
        return Err(ApiError::status(
          400,
          ErrorCode::InvalidRequest,
          "upload missing or of the wrong size",
        ));
      }
      entry.is_complete = true;
      Ok(AttachmentResponse {
        id: attachment,
        conversation_id: entry.conversation,
        size_bytes: entry.size_bytes,
        is_complete: true,
      })
    })
  }

  pub(super) async fn answer_create_multipart_attachment(
    &self,
    request: &CreateAttachmentRequest,
  ) -> Result<CreateMultipartAttachmentResponse, ApiError> {
    let created = self.create_attachment(request).await?;
    self.with(|state, _| {
      if let Some(entry) = state.attachments.get_mut(&created.id) {
        entry.maybe_parts = Some(BTreeMap::new());
      }
      Ok(CreateMultipartAttachmentResponse {
        id: created.id,
        min_part_size_bytes: FAKE_MIN_PART_BYTES,
        max_part_size_bytes: 16 * 1024 * 1024,
        max_parts: 10_000,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_presign_attachment_part(
    &self,
    attachment: AttachmentId,
    request: &PresignAttachmentPartRequest,
  ) -> Result<AttachmentPartUrlResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .attachments
        .get(&attachment)
        .filter(|entry| entry.maybe_parts.is_some() && !entry.is_complete)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "no upload in parts"))?;
      if request.part_number == 0 || request.size_bytes == 0 || request.size_bytes > entry.size_bytes {
        return Err(ApiError::status(400, ErrorCode::InvalidRequest, "bad part"));
      }
      Ok(AttachmentPartUrlResponse {
        upload_url: format!(
          "{PART_SCHEME}{attachment}/{}/{}",
          request.part_number, request.size_bytes
        ),
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_complete_multipart_attachment(
    &self,
    attachment: AttachmentId,
    request: &CompleteMultipartAttachmentRequest,
  ) -> Result<AttachmentResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .attachments
        .get_mut(&attachment)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "unknown"))?;
      if !entry.is_complete {
        let parts = entry
          .maybe_parts
          .as_ref()
          .ok_or_else(|| ApiError::status(409, ErrorCode::Conflict, "not an upload in parts"))?;
        let joined = join_fake_parts(parts, request, entry.size_bytes)?;
        entry.maybe_blob = joined;
        entry.maybe_parts = None;
        entry.is_complete = true;
      }
      Ok(AttachmentResponse {
        id: attachment,
        conversation_id: entry.conversation,
        size_bytes: entry.size_bytes,
        is_complete: true,
      })
    })
  }

  pub(super) async fn answer_keep_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self.with(|state, _| {
      if state.is_failing_keeps {
        return Err(ApiError::status(500, ErrorCode::Internal, "keeping failed"));
      }
      let entry = state
        .attachments
        .get_mut(&attachment)
        .filter(|entry| entry.is_complete)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "no such attachment"))?;
      entry.is_held = false;
      state.kept_attachments.push(attachment);
      Ok(())
    })
  }

  pub(super) async fn answer_abandon_attachment(&self, attachment: AttachmentId) -> Result<(), ApiError> {
    self.with(|state, _| {
      if state
        .attachments
        .get(&attachment)
        .is_some_and(|entry| entry.is_complete && !entry.is_held)
      {
        return Err(ApiError::status(409, ErrorCode::Conflict, "completed"));
      }
      state.attachments.remove(&attachment);
      state.abandoned_attachments.push(attachment);
      Ok(())
    })
  }

  pub(super) async fn answer_download_attachment(
    &self,
    attachment: AttachmentId,
  ) -> Result<AttachmentDownloadResponse, ApiError> {
    self.with(|state, me| {
      let entry = state
        .attachments
        .get(&attachment)
        .ok_or_else(|| ApiError::status(404, ErrorCode::AttachmentNotFound, "unknown"))?;
      let size_bytes = entry.size_bytes;
      state.member_conversation(entry.conversation, me)?;
      Ok(AttachmentDownloadResponse {
        download_url: format!("{BLOB_SCHEME}{attachment}"),
        size_bytes,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_create_background_upload(
    &self,
    request: &CreateBackgroundUploadRequest,
  ) -> Result<CreateBackgroundUploadResponse, ApiError> {
    self.with(|state, me| {
      let id: BackgroundId = state.next_id();
      state.backgrounds.insert(
        id,
        FakeBackground {
          owner: me,
          size_bytes: request.size_bytes,
          maybe_blob: None,
          is_complete: false,
        },
      );
      Ok(CreateBackgroundUploadResponse {
        id,
        upload_url: format!("{BACKGROUND_SCHEME}{id}"),
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_complete_background_upload(
    &self,
    background: BackgroundId,
  ) -> Result<(), ApiError> {
    self.with(|state, me| {
      let entry = own_background(state, me, background)?;
      if entry.maybe_blob.as_ref().map(|blob| blob.len() as u64) != Some(entry.size_bytes) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "upload missing or of the wrong size",
        ));
      }
      entry.is_complete = true;
      Ok(())
    })
  }

  pub(super) async fn answer_download_background(
    &self,
    background: BackgroundId,
  ) -> Result<BackgroundDownloadResponse, ApiError> {
    self.with(|state, me| {
      let entry = own_background(state, me, background)?;
      Ok(BackgroundDownloadResponse {
        download_url: format!("{BACKGROUND_SCHEME}{background}"),
        size_bytes: entry.size_bytes,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_delete_background(&self, background: BackgroundId) -> Result<(), ApiError> {
    self.with(|state, me| {
      own_background(state, me, background)?;
      state.backgrounds.remove(&background);
      Ok(())
    })
  }

  pub(super) async fn answer_create_org_background_upload(
    &self,
    request: &CreateOrgBackgroundUploadRequest,
  ) -> Result<CreateOrgBackgroundUploadResponse, ApiError> {
    self.with(|state, me| {
      let id: OrgBackgroundId = state.next_id();
      state.org_backgrounds.insert(
        id,
        FakeBackground {
          owner: me,
          size_bytes: request.size_bytes,
          maybe_blob: None,
          is_complete: false,
        },
      );
      Ok(CreateOrgBackgroundUploadResponse {
        id,
        upload_url: format!("{ORG_BACKGROUND_SCHEME}{id}"),
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_complete_org_background_upload(
    &self,
    background: OrgBackgroundId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      let entry = state
        .org_backgrounds
        .get_mut(&background)
        .ok_or_else(|| ApiError::status(404, ErrorCode::BackgroundNotFound, "unknown"))?;
      if entry.maybe_blob.as_ref().map(|blob| blob.len() as u64) != Some(entry.size_bytes) {
        return Err(ApiError::status(
          409,
          ErrorCode::Conflict,
          "upload missing or of the wrong size",
        ));
      }
      entry.is_complete = true;
      Ok(())
    })
  }

  pub(super) async fn answer_download_org_background(
    &self,
    background: OrgBackgroundId,
  ) -> Result<OrgBackgroundDownloadResponse, ApiError> {
    self.with(|state, _| {
      let entry = state
        .org_backgrounds
        .get(&background)
        .filter(|entry| entry.is_complete)
        .ok_or_else(|| ApiError::status(404, ErrorCode::BackgroundNotFound, "unknown"))?;
      Ok(OrgBackgroundDownloadResponse {
        download_url: format!("{ORG_BACKGROUND_SCHEME}{background}"),
        size_bytes: entry.size_bytes,
        expires_at: UnixMillis(0),
      })
    })
  }

  pub(super) async fn answer_delete_org_background(
    &self,
    background: OrgBackgroundId,
  ) -> Result<(), ApiError> {
    self.with(|state, _| {
      state
        .org_backgrounds
        .remove(&background)
        .map(drop)
        .ok_or_else(|| ApiError::status(404, ErrorCode::BackgroundNotFound, "unknown"))
    })
  }

  pub(super) fn answer_put_blob_detached(
    &self,
    url: &str,
    bytes: Vec<u8>,
    sent: crate::transfers::ByteCounter,
  ) -> super::DetachedRequest {
    let (api, url) = (self.clone(), url.to_owned());
    Box::pin(async move {
      let length = bytes.len() as u64;
      api.put_blob(&url, bytes).await?;
      sent.add(length);
      Ok(())
    })
  }

  pub(super) fn answer_put_part_detached(
    &self,
    url: &str,
    bytes: Vec<u8>,
    sent: crate::transfers::ByteCounter,
  ) -> super::DetachedPart {
    let (api, url) = (self.clone(), url.to_owned());
    Box::pin(async move {
      let length = bytes.len() as u64;
      let etag = api.with(|state, me| {
        if state.blob_refused_users.contains(&me) {
          return Err(ApiError::Network("fake server: the upload was refused".into()));
        }
        store_fake_part(state, &url, bytes)
      })?;
      sent.add(length);
      Ok(etag)
    })
  }

  pub(super) fn answer_get_blob_detached(
    &self,
    url: &str,
    maybe_max_bytes: Option<u64>,
    received: crate::transfers::ByteCounter,
  ) -> super::DetachedDownload {
    let (api, url) = (self.clone(), url.to_owned());
    Box::pin(async move {
      let blob = match maybe_max_bytes {
        Some(max_bytes) => api.get_blob_capped(&url, max_bytes).await?,
        None => api.get_blob(&url).await?,
      };
      received.add(blob.len() as u64);
      Ok(blob)
    })
  }

  pub(super) fn answer_get_blob_range_detached(
    &self,
    url: &str,
    start: u64,
    end: u64,
  ) -> super::DetachedDownload {
    let (api, url) = (self.clone(), url.to_owned());
    Box::pin(async move {
      api.with(|state, _| {
        state.download_ranges.push((start, end));
        if state.ignores_ranges {
          return Err(ApiError::Decode(
            "the storage did not answer the range asked for".into(),
          ));
        }
        let blob = blob_entry(state, &url)?
          .maybe_blob
          .as_ref()
          .ok_or(ApiError::Status {
            status: 404,
            maybe_body: None,
            maybe_retry_after: None,
          })?;
        let (start, end) = (start as usize, end as usize);
        if start >= end || end > blob.len() {
          return Err(ApiError::Status {
            status: 416,
            maybe_body: None,
            maybe_retry_after: None,
          });
        }
        Ok(blob[start..end].to_vec())
      })
    })
  }

  #[cfg(not(target_arch = "wasm32"))]
  pub(super) fn answer_get_blob_from_detached(&self, url: &str, start: u64) -> super::DetachedRange {
    /// Pieces as small as a network read; each is copied out of the stored blob only when read,
    /// so a test of the reader's memory sees the reader's buffers alone.
    const PIECE_BYTES: u64 = 16 * 1024;
    let (api, url) = (self.clone(), url.to_owned());
    Box::pin(async move {
      let (start, end) = api.with(|state, _| {
        state.download_starts.push(start);
        let start = if state.ignores_ranges { 0 } else { start };
        let length = blob_entry(state, &url)?
          .maybe_blob
          .as_ref()
          .map(|blob| blob.len() as u64)
          .ok_or(ApiError::Status {
            status: 404,
            maybe_body: None,
            maybe_retry_after: None,
          })?;
        let maybe_cut = state.download_cuts.pop_front();
        let end = maybe_cut.map_or(length, |cut| length.min(start.saturating_add(cut)));
        Ok((start.min(length), (end, length)))
      })?;
      let (stop, length) = end;
      let pieces = futures_util::stream::unfold(Some(start), move |maybe_at| {
        let (api, url) = (api.clone(), url.clone());
        async move {
          let at = maybe_at?;
          if at >= stop {
            // Cut short: the connection drops where the cut was.
            return (stop < length).then(|| (Err(ApiError::Network("the connection dropped".into())), None));
          }
          let next = stop.min(at + PIECE_BYTES);
          let piece = api.with(|state, _| {
            let blob = blob_entry(state, &url)?
              .maybe_blob
              .as_ref()
              .ok_or(ApiError::Status {
                status: 404,
                maybe_body: None,
                maybe_retry_after: None,
              })?;
            Ok(blob[at as usize..next as usize].to_vec())
          });
          Some((piece, Some(next)))
        }
      });
      Ok(super::RangedBlob {
        start,
        pieces: Box::pin(pieces),
      })
    })
  }

  pub(super) async fn answer_put_blob(&self, url: &str, bytes: Vec<u8>) -> Result<(), ApiError> {
    if let Some(raw) = url.strip_prefix(ORG_BACKGROUND_SCHEME) {
      return self.with(|state, _| {
        let entry = org_background_blob(state, raw)?;
        if bytes.len() as u64 != entry.size_bytes || entry.is_complete {
          return Err(ApiError::Status {
            status: 403,
            maybe_body: None,
            maybe_retry_after: None,
          });
        }
        entry.maybe_blob = Some(bytes);
        Ok(())
      });
    }
    if let Some(raw) = url.strip_prefix(BACKGROUND_SCHEME) {
      return self.with(|state, _| {
        let entry = background_blob(state, raw)?;
        if bytes.len() as u64 != entry.size_bytes || entry.is_complete {
          return Err(ApiError::Status {
            status: 403,
            maybe_body: None,
            maybe_retry_after: None,
          });
        }
        entry.maybe_blob = Some(bytes);
        Ok(())
      });
    }
    self.with(|state, me| {
      if state.blob_refused_users.contains(&me) {
        return Err(ApiError::Network("fake server: the upload was refused".into()));
      }
      let entry = blob_entry(state, url)?;
      if bytes.len() as u64 != entry.size_bytes || entry.is_complete {
        return Err(ApiError::Status {
          status: 403,
          maybe_body: None,
          maybe_retry_after: None,
        });
      }
      entry.maybe_blob = Some(bytes);
      Ok(())
    })
  }

  pub(super) async fn answer_get_blob_capped(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
    let blob = self.get_blob(url).await?;
    if blob.len() as u64 > max_bytes {
      return Err(ApiError::BlobTooLarge { max_bytes });
    }
    Ok(blob)
  }

  pub(super) async fn answer_get_blob(&self, url: &str) -> Result<Vec<u8>, ApiError> {
    if let Some(raw) = url.strip_prefix(STICKER_PICTURE_SCHEME) {
      return self.with(|state, _| {
        teamcraft_proto::CustomEmojiHash::from_hex(raw)
          .and_then(|sha256| state.sticker_pictures.get(&sha256).cloned())
          .ok_or(ApiError::Status {
            status: 404,
            maybe_body: None,
            maybe_retry_after: None,
          })
      });
    }
    if let Some(raw) = url.strip_prefix(CUSTOM_EMOJI_SCHEME) {
      return self.with(|state, _| {
        let picture = raw
          .parse::<i64>()
          .ok()
          .and_then(|raw| Snowflake::new(raw).ok())
          .map(teamcraft_proto::CustomEmojiId::from_snowflake)
          .and_then(|id| state.custom_emoji.get(&id))
          .map(|(_, picture)| picture.clone());
        picture.ok_or(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        })
      });
    }
    if let Some(raw) = url.strip_prefix(ORG_BACKGROUND_SCHEME) {
      return self.with(|state, _| {
        org_background_blob(state, raw)?
          .maybe_blob
          .clone()
          .ok_or(ApiError::Status {
            status: 404,
            maybe_body: None,
            maybe_retry_after: None,
          })
      });
    }
    if let Some(raw) = url.strip_prefix(BACKGROUND_SCHEME) {
      return self.with(|state, _| {
        background_blob(state, raw)?
          .maybe_blob
          .clone()
          .ok_or(ApiError::Status {
            status: 404,
            maybe_body: None,
            maybe_retry_after: None,
          })
      });
    }
    self.with(|state, _| {
      blob_entry(state, url)?
        .maybe_blob
        .clone()
        .ok_or(ApiError::Status {
          status: 404,
          maybe_body: None,
          maybe_retry_after: None,
        })
    })
  }
}

pub(super) fn org_background_blob<'a>(
  state: &'a mut State,
  raw: &str,
) -> Result<&'a mut FakeBackground, ApiError> {
  raw
    .parse::<i64>()
    .ok()
    .and_then(|raw| Snowflake::new(raw).ok())
    .map(OrgBackgroundId::from_snowflake)
    .and_then(|id| state.org_backgrounds.get_mut(&id))
    .ok_or(ApiError::Status {
      status: 404,
      maybe_body: None,
      maybe_retry_after: None,
    })
}

/// The caller's own background; others' look missing, like on the server.
pub(super) fn own_background(
  state: &mut State,
  me: UserId,
  background: BackgroundId,
) -> Result<&mut FakeBackground, ApiError> {
  state
    .backgrounds
    .get_mut(&background)
    .filter(|entry| entry.owner == me)
    .ok_or_else(|| ApiError::status(404, ErrorCode::BackgroundNotFound, "unknown"))
}

/// A background's object, by the presigned URL's ID (the URL is the credential).
pub(super) fn background_blob<'a>(
  state: &'a mut State,
  raw: &str,
) -> Result<&'a mut FakeBackground, ApiError> {
  raw
    .parse::<i64>()
    .ok()
    .and_then(|raw| Snowflake::new(raw).ok())
    .map(BackgroundId::from_snowflake)
    .and_then(|id| state.backgrounds.get_mut(&id))
    .ok_or(ApiError::Status {
      status: 404,
      maybe_body: None,
      maybe_retry_after: None,
    })
}

/// Stores a part sent to a fake presigned part URL; answers its `ETag`.
pub(super) fn store_fake_part(state: &mut State, url: &str, bytes: Vec<u8>) -> Result<String, ApiError> {
  let refused = || ApiError::Status {
    status: 404,
    maybe_body: None,
    maybe_retry_after: None,
  };
  let mut fields = url.strip_prefix(PART_SCHEME).ok_or_else(refused)?.split('/');
  let (Some(id), Some(number), Some(size)) = (fields.next(), fields.next(), fields.next()) else {
    return Err(refused());
  };
  let id = id
    .parse::<i64>()
    .ok()
    .and_then(|raw| Snowflake::new(raw).ok())
    .map(AttachmentId::from_snowflake)
    .ok_or_else(refused)?;
  let number: u16 = number.parse().map_err(|_| refused())?;
  if size.parse::<u64>().ok() != Some(bytes.len() as u64) {
    return Err(ApiError::Status {
      status: 403,
      maybe_body: None,
      maybe_retry_after: None,
    });
  }
  let is_discarding = state.is_discarding_parts;
  let parts = state
    .attachments
    .get_mut(&id)
    .and_then(|entry| entry.maybe_parts.as_mut())
    .ok_or_else(refused)?;
  let checksum = bytes.iter().fold(0u64, |sum, &byte| {
    sum.wrapping_mul(31).wrapping_add(u64::from(byte))
  });
  let etag = format!("\"{number}-{checksum:x}\"");
  parts.insert(
    number,
    FakePart {
      etag: etag.clone(),
      size_bytes: bytes.len() as u64,
      maybe_bytes: (!is_discarding).then_some(bytes),
    },
  );
  state.part_uploads += 1;
  Ok(etag)
}

/// The blob the listed parts make, like S3's CompleteMultipartUpload: every part listed with its
/// current `ETag`, numbered from 1 without gaps, of the announced size together. `None` for parts
/// the server discarded.
pub(super) fn join_fake_parts(
  parts: &BTreeMap<u16, FakePart>,
  request: &CompleteMultipartAttachmentRequest,
  size_bytes: u64,
) -> Result<Option<Vec<u8>>, ApiError> {
  let invalid = |message: &'static str| ApiError::status(409, ErrorCode::Conflict, message);
  let mut blob = Some(Vec::new());
  let mut total = 0;
  for (index, listed) in request.parts.iter().enumerate() {
    let part = parts
      .get(&listed.part_number)
      .filter(|part| usize::from(listed.part_number) == index + 1 && part.etag == listed.etag)
      .ok_or_else(|| invalid("a part is missing or out of order"))?;
    total += part.size_bytes;
    blob = match (blob, &part.maybe_bytes) {
      (Some(mut joined), Some(bytes)) => {
        joined.extend_from_slice(bytes);
        Some(joined)
      },
      _ => None,
    };
  }
  if total != size_bytes {
    return Err(invalid("the parts don't add up to the announced size"));
  }
  Ok(blob)
}

/// The attachment behind a fake presigned URL.
pub(super) fn blob_entry<'a>(state: &'a mut State, url: &str) -> Result<&'a mut FakeAttachment, ApiError> {
  let id = url
    .strip_prefix(BLOB_SCHEME)
    .and_then(|raw| raw.parse::<i64>().ok())
    .and_then(|raw| Snowflake::new(raw).ok())
    .map(AttachmentId::from_snowflake)
    .ok_or(ApiError::Status {
      status: 404,
      maybe_body: None,
      maybe_retry_after: None,
    })?;
  state.attachments.get_mut(&id).ok_or(ApiError::Status {
    status: 404,
    maybe_body: None,
    maybe_retry_after: None,
  })
}
