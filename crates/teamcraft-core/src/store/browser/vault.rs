//! Small secrets kept across page loads, outside any account's store: the web sign-in's tokens.
//!
//! Each value is sealed with AES-GCM under a non-extractable Web Crypto key, stored in the same
//! IndexedDB database, as [`super::browser_key`] does for the database key. It protects against a
//! copy of the browser's files, not against script running on the origin (e2ee.md §9.1).
//!
//! Where the browser can't keep a `CryptoKey` in IndexedDB (WebKit when wrapping it with its
//! keychain master key fails: `DataCloneError`, or a stored key that reads back as nothing, #2592),
//! the wrapping key is kept as bytes next to the records instead and imported for each use. That
//! still keeps the sign-in across reloads, but no longer protects it against a copy of the browser's
//! files (e2ee.md §9.1, "Browsers that can't keep a key").

use rand_core::{OsRng, RngCore};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CryptoKey, IdbDatabase, IdbTransactionMode, SubtleCrypto};
use zeroize::Zeroizing;

use super::browser_key::{self, WRAPPING_KEY, WRAPPING_KEY_LEN};
use super::idb::{self, KEYS, RECORDS};
use crate::store::StoreError;

/// The wrapping key as bytes, where a `CryptoKey` can't be stored.
const WRAPPING_KEY_BYTES: &str = "wrapping_key_bytes";
/// How long to wait before reading a stored key that read as nothing once more, before keeping a
/// key as bytes: WebKit's keychain may be back a moment later.
pub(super) const UNREADABLE_KEY_RETRY: std::time::Duration = std::time::Duration::from_millis(300);

/// What [`vault_get`] found under a slot. `Debug` never shows the value.
pub enum VaultValue {
  Found(Zeroizing<Vec<u8>>),
  /// Nothing was saved (or it was removed).
  Empty,
  /// A value is there, but no key of this browser opens it. `is_kept`: the stored `CryptoKey` can't
  /// be read right now, which may pass, so the value stays; otherwise the key was replaced or the
  /// record changed, and it was removed.
  Unopenable {
    is_kept: bool,
  },
}

impl std::fmt::Debug for VaultValue {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Found(_) => formatter.write_str("Found([redacted])"),
      Self::Empty => formatter.write_str("Empty"),
      Self::Unopenable { is_kept } => formatter
        .debug_struct("Unopenable")
        .field("is_kept", is_kept)
        .finish(),
    }
  }
}

/// The vault's keys as read from the database.
struct VaultKeys {
  web_crypto: StoredKey,
  maybe_bytes: Option<CryptoKey>,
}

/// The non-extractable `CryptoKey` record.
enum StoredKey {
  Missing,
  /// A record is there but isn't a key: WebKit could not unwrap it (#2592).
  Unreadable,
  Found(CryptoKey),
}

/// Seals `plaintext` under `slot` of the database `name`, replacing what was there.
pub async fn vault_put(name: &str, slot: &str, plaintext: &[u8]) -> Result<(), StoreError> {
  let database = idb::open_database(name).await?;
  let result = put(&database, slot, plaintext).await;
  database.close();
  result
}

/// The value under `slot` ([`VaultValue`]).
pub async fn vault_get(name: &str, slot: &str) -> Result<VaultValue, StoreError> {
  let database = idb::open_database(name).await?;
  let result = get(&database, slot).await;
  database.close();
  result
}

/// Removes the value under `slot`.
pub async fn vault_delete(name: &str, slot: &str) -> Result<(), StoreError> {
  let database = idb::open_database(name).await?;
  let result = delete(&database, slot).await;
  database.close();
  result
}

impl VaultKeys {
  async fn read(database: &IdbDatabase, subtle: &SubtleCrypto) -> Result<Self, StoreError> {
    let web_crypto = match read(database, KEYS, WRAPPING_KEY).await? {
      None => StoredKey::Missing,
      Some(value) => value
        .dyn_into::<CryptoKey>()
        .map_or(StoredKey::Unreadable, StoredKey::Found),
    };
    let maybe_bytes = match read(database, KEYS, WRAPPING_KEY_BYTES).await? {
      Some(bytes) => Some(key_of_bytes(subtle, &bytes).await?),
      None => None,
    };
    Ok(Self {
      web_crypto,
      maybe_bytes,
    })
  }

  /// The key new values are sealed with: the `CryptoKey` while it reads, else the one kept as bytes.
  fn sealing_key(&self) -> Option<&CryptoKey> {
    match &self.web_crypto {
      StoredKey::Found(key) => Some(key),
      StoredKey::Missing | StoredKey::Unreadable => self.maybe_bytes.as_ref(),
    }
  }

  /// Every key a value may be sealed with, the `CryptoKey` first.
  fn opening_keys(&self) -> impl Iterator<Item = &CryptoKey> {
    let maybe_web_crypto = match &self.web_crypto {
      StoredKey::Found(key) => Some(key),
      StoredKey::Missing | StoredKey::Unreadable => None,
    };
    maybe_web_crypto.into_iter().chain(self.maybe_bytes.as_ref())
  }
}

async fn put(database: &IdbDatabase, slot: &str, plaintext: &[u8]) -> Result<(), StoreError> {
  let subtle = browser_key::subtle()?;
  let mut keys = VaultKeys::read(database, &subtle).await?;
  if keys.sealing_key().is_none() && matches!(keys.web_crypto, StoredKey::Unreadable) {
    crate::platform::sleep(UNREADABLE_KEY_RETRY).await;
    keys = VaultKeys::read(database, &subtle).await?;
  }
  let key = match keys.sealing_key() {
    Some(key) => key.clone(),
    None if matches!(keys.web_crypto, StoredKey::Missing) => create_key(database, &subtle).await?,
    // A key is stored that this browser can't read now: kept, in case it reads again.
    None => create_key_bytes(database, &subtle).await?,
  };
  let sealed = browser_key::encrypt(&subtle, &key, plaintext).await?;
  write(
    database,
    RECORDS,
    slot,
    &js_sys::Uint8Array::from(sealed.as_slice()),
  )
  .await
}

/// Stores a new wrapping key unless another page stored one first (`add` refuses an existing
/// key), and returns the one that is stored: two tabs creating it at once agree on one. Where the
/// browser can't store or read back a `CryptoKey`, the key is kept as bytes instead.
async fn create_key(database: &IdbDatabase, subtle: &SubtleCrypto) -> Result<CryptoKey, StoreError> {
  let key = browser_key::generate_wrapping_key(subtle).await?;
  let transaction = database
    .transaction_with_str_and_mode(KEYS, IdbTransactionMode::Readwrite)
    .map_err(|error| idb::js_error("write vault", &error))?;
  let keys = transaction
    .object_store(KEYS)
    .map_err(|error| idb::js_error("write vault", &error))?;
  // Structured clone keeps the CryptoKey non-extractable in storage.
  match keys.add_with_key(&key, &JsValue::from_str(WRAPPING_KEY)) {
    Ok(_) => {},
    Err(error) if idb::is_data_clone_error(&error) => {
      // Only reported: from now on this browser uses the key kept as bytes, so once per browser.
      drop(idb::js_error("store vault key", &error));
      return create_key_bytes(database, subtle).await;
    },
    Err(error) => return Err(idb::js_error("write vault", &error)),
  }
  if idb::transaction_done(&transaction).await.is_err() {
    tracing::debug!("another page stored the vault key first");
  }
  match VaultKeys::read(database, subtle).await? {
    VaultKeys {
      web_crypto: StoredKey::Found(key),
      ..
    } => Ok(key),
    VaultKeys {
      maybe_bytes: Some(key),
      ..
    } => Ok(key),
    VaultKeys {
      web_crypto: StoredKey::Unreadable,
      ..
    } => {
      tracing::warn!("the vault key reads back as nothing; keeping it as bytes");
      create_key_bytes(database, subtle).await
    },
    VaultKeys {
      web_crypto: StoredKey::Missing,
      ..
    } => Err(StoreError::Database("the vault key was not stored".into())),
  }
}

/// Stores a random wrapping key as bytes unless another page stored one first, and returns the
/// stored one, imported for this page.
async fn create_key_bytes(database: &IdbDatabase, subtle: &SubtleCrypto) -> Result<CryptoKey, StoreError> {
  let mut bytes = Zeroizing::new([0u8; WRAPPING_KEY_LEN]);
  OsRng.fill_bytes(bytes.as_mut_slice());
  let transaction = database
    .transaction_with_str_and_mode(KEYS, IdbTransactionMode::Readwrite)
    .map_err(|error| idb::js_error("write vault", &error))?;
  transaction
    .object_store(KEYS)
    .and_then(|keys| {
      keys.add_with_key(
        &js_sys::Uint8Array::from(bytes.as_slice()),
        &JsValue::from_str(WRAPPING_KEY_BYTES),
      )
    })
    .map_err(|error| idb::js_error("write vault", &error))?;
  if idb::transaction_done(&transaction).await.is_err() {
    tracing::debug!("another page stored the vault key first");
  }
  let stored = read(database, KEYS, WRAPPING_KEY_BYTES)
    .await?
    .ok_or_else(|| StoreError::Database("the vault key was not stored".into()))?;
  key_of_bytes(subtle, &stored).await
}

async fn key_of_bytes(subtle: &SubtleCrypto, stored: &JsValue) -> Result<CryptoKey, StoreError> {
  let bytes = stored
    .dyn_ref::<js_sys::Uint8Array>()
    .map(|bytes| Zeroizing::new(bytes.to_vec()))
    .filter(|bytes| bytes.len() == WRAPPING_KEY_LEN)
    .ok_or_else(|| StoreError::Corrupt("stored vault key".into()))?;
  browser_key::import_wrapping_key(subtle, &bytes).await
}

async fn get(database: &IdbDatabase, slot: &str) -> Result<VaultValue, StoreError> {
  let Some(sealed) = read(database, RECORDS, slot).await? else {
    return Ok(VaultValue::Empty);
  };
  let subtle = browser_key::subtle()?;
  let keys = VaultKeys::read(database, &subtle).await?;
  if let Some(sealed) = sealed.dyn_ref::<js_sys::Uint8Array>() {
    let sealed = sealed.to_vec();
    for key in keys.opening_keys() {
      if let Some(plaintext) = browser_key::decrypt(&subtle, key, &sealed).await? {
        return Ok(VaultValue::Found(plaintext));
      }
    }
  }
  if matches!(keys.web_crypto, StoredKey::Unreadable) {
    tracing::warn!("the vault key can't be read now; keeping the sealed value");
    return Ok(VaultValue::Unopenable { is_kept: true });
  }
  tracing::warn!("a sealed browser value could not be opened; removing it");
  delete(database, slot).await?;
  Ok(VaultValue::Unopenable { is_kept: false })
}

async fn read(database: &IdbDatabase, store: &str, key: &str) -> Result<Option<JsValue>, StoreError> {
  let transaction = database
    .transaction_with_str(store)
    .map_err(|error| idb::js_error("read vault", &error))?;
  let request = transaction
    .object_store(store)
    .and_then(|records| records.get(&JsValue::from_str(key)))
    .map_err(|error| idb::js_error("read vault", &error))?;
  let value = idb::request_result(&request).await?;
  // WebKit reads a CryptoKey it can't unwrap as `null` (#2592): a record, but no key.
  Ok((!value.is_undefined()).then_some(value))
}

async fn write(database: &IdbDatabase, store: &str, key: &str, value: &JsValue) -> Result<(), StoreError> {
  let transaction = database
    .transaction_with_str_and_mode(store, IdbTransactionMode::Readwrite)
    .map_err(|error| idb::js_error("write vault", &error))?;
  transaction
    .object_store(store)
    .and_then(|records| records.put_with_key(value, &JsValue::from_str(key)))
    .map_err(|error| idb::js_error("write vault", &error))?;
  idb::transaction_done(&transaction).await
}

async fn delete(database: &IdbDatabase, slot: &str) -> Result<(), StoreError> {
  let transaction = database
    .transaction_with_str_and_mode(RECORDS, IdbTransactionMode::Readwrite)
    .map_err(|error| idb::js_error("delete vault", &error))?;
  transaction
    .object_store(RECORDS)
    .and_then(|records| records.delete(&JsValue::from_str(slot)))
    .map_err(|error| idb::js_error("delete vault", &error))?;
  idb::transaction_done(&transaction).await
}
