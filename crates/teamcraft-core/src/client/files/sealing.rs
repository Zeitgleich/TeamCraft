//! Reading a file to upload, its thumbnail and preview, and its encryption.

use rand_core::OsRng;

use teamcraft_crypto::attachment::{DEFAULT_CHUNK_SIZE, EncryptedAttachment, encrypt_attachment};
use teamcraft_proto::Base64Bytes;

use crate::store::ImageDimensions;

use super::{MAX_APP_THUMBNAIL_BYTES, PendingFile, UploadSource};

/// A file read, encrypted and measured for its upload, with the thumbnail made from it.
pub(super) struct SealedFile {
  pub(super) content_len: u64,
  pub(super) maybe_made: Option<Vec<u8>>,
  pub(super) maybe_dimensions: Option<ImageDimensions>,
  pub(super) encrypted: EncryptedAttachment,
}

/// Reads, thumbnails and encrypts `file`. Natively on a blocking thread (#1579): this is seconds of
/// work for a big photo on a phone, and on the engine's thread it held up every other job (the app's
/// sends and reads included) while a share's files went up one after another.
#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn seal_file(file: &PendingFile, makes_thumbnails: bool) -> Result<SealedFile, ()> {
  let source = file.source.clone();
  let (size_bytes, media_type) = (file.size_bytes, file.media_type.clone());
  // Only a browser's picked file is read asynchronously; it never gets here natively.
  let maybe_read = match &source {
    UploadSource::Picked { .. } => Some(read_source(&source, size_bytes).await?),
    UploadSource::Bytes { .. } | UploadSource::Path { .. } => None,
  };
  tokio::task::spawn_blocking(move || {
    let content = match maybe_read {
      Some(content) => content,
      None => read_source_now(&source)?,
    };
    let maybe_made = if makes_thumbnails && crate::thumbnail::is_image(&media_type) {
      crate::thumbnail::thumbnail(&content, &media_type)
    } else {
      None
    };
    seal_content(content, maybe_made, &media_type)
  })
  .await
  .map_err(|error| tracing::warn!(%error, "the file's encryption stopped"))?
}

/// [`seal_file`] in the browser: the page's codecs are asynchronous and there is one thread.
#[cfg(target_arch = "wasm32")]
pub(super) async fn seal_file(file: &PendingFile, makes_thumbnails: bool) -> Result<SealedFile, ()> {
  let content = read_source(&file.source, file.size_bytes).await?;
  let maybe_made = if makes_thumbnails {
    crate::thumbnail::make_thumbnail(&content, &file.media_type).await
  } else {
    None
  };
  seal_content(content, maybe_made, &file.media_type)
}

fn seal_content(content: Vec<u8>, maybe_made: Option<Vec<u8>>, media_type: &str) -> Result<SealedFile, ()> {
  // Receivers reserve the picture's space before anything loads (issue #316).
  let maybe_dimensions = crate::thumbnail::image_dimensions(&content, media_type)
    .map(|(width, height)| ImageDimensions { width, height });
  let encrypted = encrypt_attachment(&content, DEFAULT_CHUNK_SIZE, &mut OsRng).map_err(|_| ())?;
  Ok(SealedFile {
    content_len: content.len() as u64,
    maybe_made,
    maybe_dimensions,
    encrypted,
  })
}

/// The app's thumbnail of `file`, if it is small enough to travel in the message.
pub(super) fn app_thumbnail(file: &PendingFile) -> Option<&[u8]> {
  file
    .maybe_thumbnail
    .as_ref()
    .map(Base64Bytes::as_slice)
    .filter(|thumbnail| thumbnail.len() <= MAX_APP_THUMBNAIL_BYTES)
}

/// A waiting picture's preview (#1585): its upright size and, where the core can make one, its
/// thumbnail.
pub(super) struct PicturePreview {
  pub(super) dimensions: ImageDimensions,
  pub(super) maybe_thumbnail: Option<Vec<u8>>,
}

/// Reads `file` and makes its [`PicturePreview`]; `None` when it can't be read or isn't a picture
/// the core reads. Natively on a blocking thread, like [`seal_file`]: decoding a big photo takes
/// seconds on a phone.
#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn preview_picture(file: &PendingFile) -> Option<PicturePreview> {
  let source = file.source.clone();
  let media_type = file.media_type.clone();
  let maybe_read = match &source {
    UploadSource::Picked { .. } => Some(read_source(&source, file.size_bytes).await.ok()?),
    UploadSource::Bytes { .. } | UploadSource::Path { .. } => None,
  };
  tokio::task::spawn_blocking(move || {
    let content = match maybe_read {
      Some(content) => content,
      None => read_source_now(&source).ok()?,
    };
    let (width, height) = crate::thumbnail::image_dimensions(&content, &media_type)?;
    Some(PicturePreview {
      dimensions: ImageDimensions { width, height },
      maybe_thumbnail: crate::thumbnail::thumbnail(&content, &media_type),
    })
  })
  .await
  .map_err(|error| tracing::warn!(%error, "the picture's preview stopped"))
  .ok()
  .flatten()
}

/// [`preview_picture`] in the browser: the page's codecs are asynchronous and there is one thread.
#[cfg(target_arch = "wasm32")]
pub(super) async fn preview_picture(file: &PendingFile) -> Option<PicturePreview> {
  let content = read_source(&file.source, file.size_bytes).await.ok()?;
  let (width, height) = crate::thumbnail::image_dimensions(&content, &file.media_type)?;
  Some(PicturePreview {
    dimensions: ImageDimensions { width, height },
    maybe_thumbnail: crate::thumbnail::make_thumbnail(&content, &file.media_type).await,
  })
}

/// A file's bytes, read on the calling (blocking) thread.
#[cfg(not(target_arch = "wasm32"))]
fn read_source_now(source: &UploadSource) -> Result<Vec<u8>, ()> {
  match source {
    UploadSource::Bytes { bytes } => Ok(bytes.as_slice().to_vec()),
    UploadSource::Path { path } => std::fs::read(path).map_err(|error| {
      tracing::warn!(%error, "could not read a file to upload");
    }),
    UploadSource::Picked { .. } => Err(()),
  }
}

async fn read_source(source: &UploadSource, size_bytes: u64) -> Result<Vec<u8>, ()> {
  match source {
    UploadSource::Bytes { bytes } => Ok(bytes.as_slice().to_vec()),
    #[cfg(not(target_arch = "wasm32"))]
    UploadSource::Path { path } => std::fs::read(path).map_err(|error| {
      tracing::warn!(%error, "could not read a file to upload");
    }),
    #[cfg(target_arch = "wasm32")]
    UploadSource::Path { .. } => Err(()),
    UploadSource::Picked { handle } => crate::picked_files::read(handle, 0, size_bytes, size_bytes)
      .await
      .map(|bytes| bytes.to_vec())
      .ok_or(()),
  }
}
