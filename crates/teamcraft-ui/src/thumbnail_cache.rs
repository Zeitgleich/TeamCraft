//! The thumbnails the core's answers name (issue #2674), as `blob:` URLs of this page.
//!
//! An answer carries a [`ThumbnailRef`], not the bytes. Before an answer reaches the views,
//! [`warm`] fetches the thumbnails it names that aren't here yet, all in one query, so a view finds
//! each one at once ([`url`]) and draws it on its first paint: nothing pops in after the row. An
//! album's thumbnails cross from the core once per run instead of in every read of its message, and
//! an upload's progress ticks carry no pictures.
//!
//! Least recently used first out within [`THUMBNAIL_CACHE_BUDGET_BYTES`]. A view still showing an
//! evicted thumbnail keeps its own reference; the URL is revoked once nobody holds it.

use std::cell::RefCell;
use std::rc::Rc;

use teamcraft_client_api::remote::{ChatAnswer, ChatQuery};
use teamcraft_client_api::thumbnails::{ThumbnailKey, ThumbnailRef, named_in};

use crate::media_cache::Lru;
use crate::object_url::ObjectUrl;

/// Thumbnail bytes the page keeps at most: hundreds of thumbnails, more than a screen and its
/// neighbours show. Within the memory budget of docs/performance.md beside the media cache.
pub const THUMBNAIL_CACHE_BUDGET_BYTES: u64 = 24 * 1024 * 1024;
/// Thumbnails asked for in one query at most: a page of files names up to 120.
const MAX_THUMBNAILS_PER_QUERY: usize = 40;

thread_local! {
  static CACHE: RefCell<Lru<ThumbnailKey, Rc<ObjectUrl>>> = RefCell::new(Lru::new(THUMBNAIL_CACHE_BUDGET_BYTES));
}

/// The thumbnail's URL when the page has it; `None` before [`warm`] fetched it, or when the core
/// no longer held it.
pub fn url(reference: &ThumbnailRef) -> Option<Rc<ObjectUrl>> {
  CACHE.with(|cache| cache.borrow_mut().get(&reference.key))
}

/// [`url`] of an optional reference.
pub fn maybe_url(maybe_reference: Option<&ThumbnailRef>) -> Option<Rc<ObjectUrl>> {
  maybe_reference.and_then(url)
}

/// Fetches what `answer` names and the page doesn't have yet, before the answer goes to the views.
/// A failed fetch leaves those thumbnails out; the views show the file without its picture, and the
/// next answer naming them tries again.
pub async fn warm(answer: &ChatAnswer) {
  let missing = missing_keys(named_in(answer));
  for keys in missing.chunks(MAX_THUMBNAILS_PER_QUERY) {
    let query = ChatQuery::Thumbnails { keys: keys.to_vec() };
    match crate::remote_backend::core_query_unwarmed(query).await {
      Ok(ChatAnswer::Thumbnails { thumbnails }) => keep(thumbnails),
      Ok(_) => tracing::debug!("unexpected answer to thumbnails"),
      Err(error) => tracing::debug!(%error, "thumbnails not read"),
    }
  }
}

/// Keeps a thumbnail this page made or holds itself (a picture going up before the core lists it,
/// the demo's pictures) and returns its reference, as an answer of the core would name it.
pub fn keep_local(bytes: &[u8]) -> ThumbnailRef {
  let reference = ThumbnailRef::of(bytes);
  CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.get(&reference.key).is_none()
      && let Some(url) = url_for(bytes)
    {
      cache.insert(reference.key.clone(), Rc::new(url), bytes.len() as u64);
    }
  });
  reference
}

/// The keys among `named` that aren't here, each once.
fn missing_keys<'a>(named: impl IntoIterator<Item = &'a ThumbnailKey>) -> Vec<ThumbnailKey> {
  let mut missing: Vec<ThumbnailKey> = Vec::new();
  CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    for key in named {
      if !missing.contains(key) && cache.get(key).is_none() {
        missing.push(key.clone());
      }
    }
  });
  missing
}

fn keep(thumbnails: Vec<teamcraft_client_api::thumbnails::ThumbnailBytes>) {
  CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    for thumbnail in thumbnails {
      let Some(bytes) = thumbnail.maybe_bytes else {
        continue;
      };
      if let Some(url) = url_for(&bytes) {
        cache.insert(thumbnail.key, Rc::new(url), bytes.len() as u64);
      }
    }
  });
}

/// A `blob:` URL of thumbnail bytes; only a browser makes them (native tests keep no pictures).
fn url_for(bytes: &[u8]) -> Option<ObjectUrl> {
  #[cfg(target_arch = "wasm32")]
  return ObjectUrl::from_thumbnail(bytes);
  #[cfg(not(target_arch = "wasm32"))]
  {
    let _ = bytes;
    None
  }
}
