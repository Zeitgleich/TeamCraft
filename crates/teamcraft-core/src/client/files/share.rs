//! Share links to a file (e2ee.md §4.5.1).

use rand_core::OsRng;
use serde::{Deserialize, Serialize};

use teamcraft_crypto::attachment::AttachmentKey;
use teamcraft_crypto::backup::Argon2Settings;
use teamcraft_crypto::secret::{SecretBytes, SymmetricKey};
use teamcraft_crypto::share_link::create_fragment;
use teamcraft_proto::{AttachmentId, ConversationId, CreateShareLinkRequest};

use crate::api::{ApiError, ServerApi};
use crate::client::Client;
use crate::error::CoreError;
use crate::records;
use crate::store::{LocalStore, Table};

use super::{find_attachment, is_status};

/// Argon2id for share link passwords: the browser download page runs it in WebAssembly, so it is
/// lighter than the backup passphrase's (the link itself is the main secret).
const SHARE_LINK_ARGON2: Argon2Settings = Argon2Settings {
  memory_kib: 32 * 1024,
  iterations: 3,
  parallelism: 1,
};

/// A share link this user created (only its creator has the fragment).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredShareLink {
  pub attachment_id: AttachmentId,
  pub share_id: String,
  /// Including the `#fragment` with the key.
  pub url: String,
  #[serde(rename = "expires_at", default, skip_serializing_if = "Option::is_none")]
  pub maybe_expires_at: Option<i64>,
  #[serde(rename = "max_downloads", default, skip_serializing_if = "Option::is_none")]
  pub maybe_max_downloads: Option<u32>,
  pub has_password: bool,
  /// Downloads so far, as of the last refresh from the server.
  #[serde(default)]
  pub download_count: u32,
}

/// Options of a new share link.
#[derive(Default)]
pub struct ShareLinkSettings {
  /// How long the link lasts from now; the server counts from its own clock and caps it.
  pub maybe_expires_in_seconds: Option<u64>,
  pub maybe_max_downloads: Option<u32>,
  pub maybe_password: Option<SecretBytes>,
}

pub fn share_links(
  store: &impl LocalStore,
  attachment: AttachmentId,
) -> Result<Vec<StoredShareLink>, CoreError> {
  Ok(records::get_json(store, Table::ShareLinks, &attachment.to_string())?.unwrap_or_default())
}

impl<A: ServerApi, S: LocalStore> Client<A, S> {
  /// Creates a public download link for a file of the conversation (e2ee.md §4.5.1).
  pub async fn create_share_link(
    &mut self,
    conversation: ConversationId,
    attachment: AttachmentId,
    settings: ShareLinkSettings,
  ) -> Result<StoredShareLink, CoreError> {
    let reference = find_attachment(&self.store, conversation, attachment)?
      .ok_or_else(|| CoreError::Corrupt("no such file in this conversation".into()))?;
    let key = SymmetricKey::from_slice(reference.key.as_slice())
      .ok_or_else(|| CoreError::Corrupt("bad attachment key".into()))?;
    let fragment = create_fragment(
      &AttachmentKey::from_key(key),
      &reference.file_name,
      settings.maybe_password.as_ref(),
      SHARE_LINK_ARGON2,
      &mut OsRng,
    )
    .map_err(|error| CoreError::Corrupt(error.to_string()))?;
    let response = self
      .api
      .create_share_link(
        attachment,
        &CreateShareLinkRequest {
          attachment_id: attachment,
          maybe_expires_at: None,
          maybe_expires_in_seconds: settings.maybe_expires_in_seconds,
          maybe_max_downloads: settings.maybe_max_downloads,
          is_password_protected: settings.maybe_password.is_some(),
        },
      )
      .await?;
    let link = StoredShareLink {
      attachment_id: attachment,
      // The server only knows the link's URL when its public URL is configured.
      url: format!(
        "{}#{fragment}",
        response.maybe_url.clone().ok_or(ApiError::Unsupported(
          "the server has no public URL configured for share links"
        ))?
      ),
      share_id: response.id,
      // What the server granted (its defaults and caps), not what was asked for.
      maybe_expires_at: Some(response.expires_at.0),
      maybe_max_downloads: response.maybe_max_downloads,
      has_password: settings.maybe_password.is_some(),
      download_count: 0,
    };
    let mut links = share_links(&self.store, attachment)?;
    links.push(link.clone());
    records::put_json(&self.store, Table::ShareLinks, &attachment.to_string(), &links)?;
    Ok(link)
  }

  /// Stops a share link from working and forgets it. A link the server no longer knows or has
  /// revoked already is gone either way.
  pub async fn revoke_share_link(
    &mut self,
    attachment: AttachmentId,
    share_id: &str,
  ) -> Result<(), CoreError> {
    match self.api.revoke_share_link(share_id).await {
      Ok(()) => {},
      Err(error) if is_status(&error, 409) || is_status(&error, 404) => {},
      Err(error) => return Err(error.into()),
    }
    let mut links = share_links(&self.store, attachment)?;
    links.retain(|link| link.share_id != share_id);
    records::put_json(&self.store, Table::ShareLinks, &attachment.to_string(), &links)?;
    Ok(())
  }

  /// Updates the download counts of the file's links from the server and forgets the ones that were
  /// revoked (maybe by an admin or on another device) or have expired.
  pub async fn refresh_share_links(&mut self, attachment: AttachmentId) -> Result<(), CoreError> {
    let mut links = share_links(&self.store, attachment)?;
    if links.is_empty() {
      return Ok(());
    }
    let listed = self.api.list_share_links().await?.links;
    let now = self.now_ms();
    links.retain_mut(
      |link| match listed.iter().find(|listed| listed.id == link.share_id) {
        Some(listed) if listed.is_revoked || listed.expires_at.0 <= now => false,
        Some(listed) => {
          link.download_count = listed.download_count;
          true
        },
        // The list is capped; a link missing from it is not necessarily gone.
        None => true,
      },
    );
    records::put_json(&self.store, Table::ShareLinks, &attachment.to_string(), &links)?;
    Ok(())
  }
}
