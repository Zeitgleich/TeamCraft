//! Record encryption for local stores without built-in encryption (the browser's IndexedDB,
//! e2ee.md §9).
//!
//! From the 256-bit database key, HKDF-SHA256 derives two keys:
//!
//! * a **lookup key**: each record's storage key is `HKDF-Expand(lookup key, labeled(namespace,
//!   name))`, a pseudorandom 32-byte ID, so table names, conversation IDs and message IDs don't
//!   appear in the database;
//! * a **record key**: the record (its plaintext name and value) is sealed with XChaCha20-Poly1305,
//!   with the lookup ID as associated data, so a record can't be moved to another ID unnoticed.
//!
//! Layout of a sealed record: `version (1) || nonce (24) || ciphertext || tag (16)`.

use hkdf::Hkdf;
use rand_core::CryptoRngCore;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::aead::{self, NONCE_LEN, TAG_LEN};
use crate::domain::{
  self, LOCAL_STORE_LOOKUP, LOCAL_STORE_LOOKUP_KEY, LOCAL_STORE_RECORD, LOCAL_STORE_SQL_KEY,
  MEDIA_CACHE_ROOT_KEY, SQLCIPHER_FILE_SALT,
};
use crate::secret::{SYMMETRIC_KEY_LEN, SecretBytes, SymmetricKey};

const RECORD_VERSION: u8 = 1;
/// Length of a lookup ID.
pub const LOOKUP_ID_LEN: usize = 32;
/// Length of SQLCipher's salt (its `FILE_HEADER_SZ`): the first 16 bytes of an encrypted database.
pub const SQLCIPHER_SALT_LEN: usize = 16;

/// The keys derived from a local database key.
pub struct LocalStoreKeys {
  lookup: SymmetricKey,
  record: SymmetricKey,
}

/// The storage key of one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LookupId(pub [u8; LOOKUP_ID_LEN]);

#[derive(Debug, thiserror::Error)]
pub enum LocalStoreError {
  #[error("a stored record is malformed, was tampered with or belongs to another key")]
  BadRecord,
  #[error("encryption failed")]
  Encrypt,
}

impl LocalStoreKeys {
  pub fn derive(database_key: &SymmetricKey) -> Self {
    let hkdf = Hkdf::<Sha256>::new(None, database_key.expose_secret());
    Self {
      lookup: expand(&hkdf, LOCAL_STORE_LOOKUP_KEY.as_bytes()),
      record: expand(&hkdf, LOCAL_STORE_RECORD.as_bytes()),
    }
  }

  /// The keys of the persistent media cache (e2ee.md §9.6): derived like the store's, but from a
  /// root key of their own (`HKDF(database key, "media cache root key")`), so the cache's keys and
  /// the store's never come from the same HKDF input.
  pub fn derive_media_cache(database_key: &SymmetricKey) -> Self {
    let hkdf = Hkdf::<Sha256>::new(None, database_key.expose_secret());
    Self::derive(&expand(&hkdf, MEDIA_CACHE_ROOT_KEY.as_bytes()))
  }

  /// The key of the browser's encrypted SQLite database (e2ee.md §9.1, store plan S6):
  /// `HKDF(database key, "local store sql key")`. SQLite3 Multiple Ciphers takes it as a raw key
  /// (no passphrase derivation). Apart from the sealed records' keys, because the copy from the
  /// sealed store keeps both under the same database key for a while.
  pub fn derive_sql_database_key(database_key: &SymmetricKey) -> SymmetricKey {
    let hkdf = Hkdf::<Sha256>::new(None, database_key.expose_secret());
    expand(&hkdf, LOCAL_STORE_SQL_KEY.as_bytes())
  }

  /// The pseudorandom ID under which `name` in `namespace` is stored.
  pub fn lookup_id(&self, namespace: &str, name: &[u8]) -> LookupId {
    let mut body = Vec::with_capacity(4 + namespace.len() + name.len());
    // Length-prefixed, so ("ab", "c") and ("a", "bc") differ.
    body.extend_from_slice(&u32::try_from(namespace.len()).unwrap_or(u32::MAX).to_be_bytes());
    body.extend_from_slice(namespace.as_bytes());
    body.extend_from_slice(name);
    // Invariant: the lookup key has the hash length, which is a valid PRK.
    let Ok(hkdf) = Hkdf::<Sha256>::from_prk(self.lookup.expose_secret()) else {
      unreachable!("a 32-byte PRK is valid for HKDF-SHA256");
    };
    let mut id = [0u8; LOOKUP_ID_LEN];
    if hkdf
      .expand(&domain::labeled(LOCAL_STORE_LOOKUP, &body), &mut id)
      .is_err()
    {
      unreachable!("HKDF output length is valid");
    }
    LookupId(id)
  }

  /// Seals a record stored under `id`. A fresh random nonce is drawn per call.
  pub fn seal(
    &self,
    id: &LookupId,
    plaintext: &[u8],
    rng: &mut (impl CryptoRngCore + ?Sized),
  ) -> Result<Vec<u8>, LocalStoreError> {
    let (nonce, ciphertext) =
      aead::seal(&self.record, &aad(id), plaintext, rng).map_err(|_| LocalStoreError::Encrypt)?;
    let mut sealed = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
    sealed.push(RECORD_VERSION);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(sealed)
  }

  /// Opens a record read from `id`.
  pub fn open(&self, id: &LookupId, sealed: &[u8]) -> Result<SecretBytes, LocalStoreError> {
    let (&version, rest) = sealed.split_first().ok_or(LocalStoreError::BadRecord)?;
    if version != RECORD_VERSION || rest.len() < NONCE_LEN + TAG_LEN {
      return Err(LocalStoreError::BadRecord);
    }
    let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
    let nonce: &[u8; NONCE_LEN] = nonce.try_into().map_err(|_| LocalStoreError::BadRecord)?;
    aead::open(&self.record, nonce, &aad(id), ciphertext).map_err(|_| LocalStoreError::BadRecord)
  }
}

/// SQLCipher's salt for a database keyed by `database_key` whose first 32 bytes stay a plaintext
/// SQLite header (e2ee.md §9.2, the iOS store; #2528). SQLCipher otherwise keeps a random salt in
/// those bytes; with the header in plaintext the salt must come from outside the file. Derived, not
/// stored: `HKDF-SHA256(database key, "sqlcipher file salt")`, so it lives where the key lives (the
/// shared Keychain) and can never be lost apart from it. Not secret in SQLCipher's design (it is
/// plaintext in every other SQLCipher file); with a raw 256-bit key it only separates the page MAC
/// key from the encryption key. Each account's key is random, so each store's salt is its own.
pub fn sqlcipher_file_salt(database_key: &SymmetricKey) -> [u8; SQLCIPHER_SALT_LEN] {
  let hkdf = Hkdf::<Sha256>::new(None, database_key.expose_secret());
  let mut salt = [0u8; SQLCIPHER_SALT_LEN];
  // Invariant: 16 bytes is far below HKDF-SHA256's 8160-byte output limit.
  if hkdf.expand(SQLCIPHER_FILE_SALT.as_bytes(), &mut salt).is_err() {
    unreachable!("HKDF output length is valid");
  }
  salt
}

impl std::fmt::Debug for LocalStoreKeys {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("LocalStoreKeys([redacted])")
  }
}

fn aad(id: &LookupId) -> Vec<u8> {
  domain::labeled(LOCAL_STORE_RECORD, &id.0)
}

fn expand(hkdf: &Hkdf<Sha256>, info: &[u8]) -> SymmetricKey {
  let mut output = Zeroizing::new([0u8; SYMMETRIC_KEY_LEN]);
  // Invariant: 32 bytes is far below HKDF-SHA256's 8160-byte output limit.
  if hkdf.expand(info, output.as_mut()).is_err() {
    unreachable!("HKDF output length is valid");
  }
  SymmetricKey::from_bytes(*output)
}

#[cfg(test)]
mod tests {
  use rand_core::OsRng;

  use super::*;

  /// `sqlcipher_file_salt` of the key of 32 bytes `0x01` (HKDF-SHA256, computed apart from this
  /// crate).
  const SALT_OF_KEY_ONES: [u8; SQLCIPHER_SALT_LEN] = [
    0x49, 0x56, 0xfe, 0x34, 0xf3, 0x15, 0x20, 0x23, 0x6c, 0xb0, 0xef, 0xdc, 0xac, 0x6d, 0xce, 0x5d,
  ];

  #[test]
  fn media_cache_keys_are_apart_from_the_stores() {
    let database_key = SymmetricKey::from_bytes([1; SYMMETRIC_KEY_LEN]);
    let store = LocalStoreKeys::derive(&database_key);
    let media = LocalStoreKeys::derive_media_cache(&database_key);
    assert_ne!(store.lookup_id("n", b"x"), media.lookup_id("n", b"x"));
    let id = media.lookup_id("n", b"x");
    let sealed = media.seal(&id, b"picture", &mut OsRng).unwrap();
    assert!(
      store.open(&id, &sealed).is_err(),
      "the store's record key doesn't open it"
    );
    assert_eq!(media.open(&id, &sealed).unwrap().expose_secret(), b"picture");
  }

  #[test]
  fn the_sqlcipher_salt_is_fixed_per_key_and_apart_from_it() {
    let key = SymmetricKey::from_bytes([1; SYMMETRIC_KEY_LEN]);
    let salt = sqlcipher_file_salt(&key);

    assert_eq!(
      salt,
      sqlcipher_file_salt(&SymmetricKey::from_bytes([1; SYMMETRIC_KEY_LEN]))
    );
    assert_ne!(
      salt,
      sqlcipher_file_salt(&SymmetricKey::from_bytes([2; SYMMETRIC_KEY_LEN]))
    );
    assert_ne!(salt[..], key.expose_secret()[..SQLCIPHER_SALT_LEN]);
    // Known answer: the derivation (label, hash, length) never changes, or every iOS store
    // stops opening.
    assert_eq!(salt, SALT_OF_KEY_ONES);
  }

  #[test]
  fn sql_key_is_apart_from_the_database_key_and_stable() {
    let database_key = SymmetricKey::from_bytes([1; SYMMETRIC_KEY_LEN]);
    let sql = LocalStoreKeys::derive_sql_database_key(&database_key);
    assert_ne!(sql.expose_secret(), database_key.expose_secret());
    assert_eq!(
      sql.expose_secret(),
      LocalStoreKeys::derive_sql_database_key(&database_key).expose_secret()
    );
    let other = SymmetricKey::from_bytes([2; SYMMETRIC_KEY_LEN]);
    assert_ne!(
      sql.expose_secret(),
      LocalStoreKeys::derive_sql_database_key(&other).expose_secret()
    );
  }

  #[test]
  fn records_round_trip() {
    let keys = keys(1);
    let id = keys.lookup_id("messages", b"conversation 7");
    let sealed = keys.seal(&id, b"hello", &mut OsRng).unwrap();
    assert_eq!(keys.open(&id, &sealed).unwrap().expose_secret(), b"hello");
    assert!(!sealed.windows(5).any(|window| window == b"hello"));
  }

  #[test]
  fn lookup_ids_are_deterministic_per_key_and_separate_names() {
    let keys_a = keys(1);
    assert_eq!(
      keys_a.lookup_id("table", b"key"),
      keys_a.lookup_id("table", b"key")
    );
    assert_ne!(keys_a.lookup_id("ab", b"c"), keys_a.lookup_id("a", b"bc"));
    assert_ne!(
      keys_a.lookup_id("table", b"key"),
      keys(2).lookup_id("table", b"key")
    );
  }

  #[test]
  fn tampered_moved_or_foreign_records_are_rejected() {
    let keys_a = keys(1);
    let id = keys_a.lookup_id("t", b"one");
    let sealed = keys_a.seal(&id, b"value", &mut OsRng).unwrap();

    let mut tampered = sealed.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(keys_a.open(&id, &tampered).is_err());
    // Moved to another record's ID.
    assert!(keys_a.open(&keys_a.lookup_id("t", b"two"), &sealed).is_err());
    // Another database key.
    assert!(keys(2).open(&id, &sealed).is_err());
    // Truncated, empty and unknown versions.
    assert!(keys_a.open(&id, &sealed[..10]).is_err());
    assert!(keys_a.open(&id, &[]).is_err());
    let mut future = sealed;
    future[0] = 2;
    assert!(keys_a.open(&id, &future).is_err());
  }

  fn keys(seed: u8) -> LocalStoreKeys {
    LocalStoreKeys::derive(&SymmetricKey::from_bytes([seed; SYMMETRIC_KEY_LEN]))
  }
}
