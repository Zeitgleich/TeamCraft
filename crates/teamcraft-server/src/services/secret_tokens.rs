//! Random secrets the server hands out once and keeps as a hash only (bot tokens, CalDAV app
//! passwords, subscribe links): 32 random bytes as a prefix plus base64url, stored as SHA-256, so a
//! database leak yields no working secret. A prefix tells the kinds apart before any lookup.

use aws_lc_rs::digest;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::error::ApiError;

const TOKEN_BYTES: usize = 32;

/// A new secret with `prefix`, and its hash to store.
pub fn new_secret_token(prefix: &str) -> Result<(String, Vec<u8>), ApiError> {
  let mut bytes = [0_u8; TOKEN_BYTES];
  aws_lc_rs::rand::fill(&mut bytes).map_err(|_| ApiError::Internal("random source failed".into()))?;
  let token = format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes));
  let hash = hash_secret_token(&token);
  Ok((token, hash))
}

/// The hash a secret is stored and looked up by.
pub fn hash_secret_token(token: &str) -> Vec<u8> {
  digest::digest(&digest::SHA256, token.as_bytes())
    .as_ref()
    .to_vec()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn tokens_are_prefixed_long_and_hashed_deterministically() {
    let (token, hash) = new_secret_token("tcx_").unwrap();
    assert!(token.starts_with("tcx_") && token.len() >= 40);
    assert_eq!(hash, hash_secret_token(&token));
    assert_eq!(hash.len(), 32);
    assert_ne!(new_secret_token("tcx_").unwrap().0, token);
  }
}
