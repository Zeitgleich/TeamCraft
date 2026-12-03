//! Padding a plaintext to a size bucket before it is sealed, so the ciphertext's length tells the
//! server only the bucket (docs/calendar.md §5.2, §5.3: an event's exact size gives away the length
//! of its description and the number of attendees).
//!
//! The padded form is `u32 length (big-endian) || plaintext || zeros`, sized to the bucket. It sits
//! inside the AEAD, so the length prefix is authenticated with everything else.

use zeroize::Zeroizing;

/// The smallest bucket: most events are a few hundred bytes of iCalendar.
pub(crate) const MIN_BUCKET_BYTES: usize = 256;
/// Buckets double up to this size and grow by it above, so a large object wastes at most this much.
pub(crate) const LINEAR_STEP_BYTES: usize = 16 * 1024;
const LENGTH_PREFIX_LEN: usize = 4;

/// Why a padded plaintext was refused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PaddingError {
  #[error("plaintext of {0} bytes is too large to pad")]
  TooLarge(usize),
  #[error("padded plaintext is malformed")]
  Malformed,
}

/// `plaintext` with its length in front, filled with zeros to its bucket.
pub(crate) fn pad(plaintext: &[u8]) -> Result<Zeroizing<Vec<u8>>, PaddingError> {
  let length = u32::try_from(plaintext.len()).map_err(|_| PaddingError::TooLarge(plaintext.len()))?;
  let bucket = bucket_len(plaintext.len() + LENGTH_PREFIX_LEN);
  let mut padded = Zeroizing::new(Vec::with_capacity(bucket));
  padded.extend_from_slice(&length.to_be_bytes());
  padded.extend_from_slice(plaintext);
  padded.resize(bucket, 0);
  Ok(padded)
}

/// The plaintext inside a padded form: the length must fit and the rest must be zeros.
pub(crate) fn unpad(padded: &[u8]) -> Result<&[u8], PaddingError> {
  let (prefix, rest) = padded
    .split_first_chunk::<LENGTH_PREFIX_LEN>()
    .ok_or(PaddingError::Malformed)?;
  let length = usize::try_from(u32::from_be_bytes(*prefix)).map_err(|_| PaddingError::Malformed)?;
  if length > rest.len() || rest[length..].iter().any(|byte| *byte != 0) {
    return Err(PaddingError::Malformed);
  }
  Ok(&rest[..length])
}

/// The bucket for `len` bytes: the next power of two from [`MIN_BUCKET_BYTES`] up to
/// [`LINEAR_STEP_BYTES`], then the next multiple of it.
pub(crate) fn bucket_len(len: usize) -> usize {
  if len <= LINEAR_STEP_BYTES {
    len.next_power_of_two().max(MIN_BUCKET_BYTES)
  } else {
    len.div_ceil(LINEAR_STEP_BYTES) * LINEAR_STEP_BYTES
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn round_trips_and_hides_the_length_within_a_bucket() {
    for plaintext in [&b""[..], b"a", &[7u8; 252], &[7u8; 253], &[1u8; 20_000]] {
      let padded = pad(plaintext).unwrap();
      assert_eq!(padded.len(), bucket_len(plaintext.len() + LENGTH_PREFIX_LEN));
      assert_eq!(unpad(&padded).unwrap(), plaintext);
    }
    assert_eq!(pad(b"short").unwrap().len(), pad(&[0u8; 200]).unwrap().len());
  }

  #[test]
  fn buckets_double_then_grow_linearly() {
    assert_eq!(bucket_len(0), 256);
    assert_eq!(bucket_len(256), 256);
    assert_eq!(bucket_len(257), 512);
    assert_eq!(bucket_len(16 * 1024), 16 * 1024);
    assert_eq!(bucket_len(16 * 1024 + 1), 32 * 1024);
    assert_eq!(bucket_len(40 * 1024), 48 * 1024);
  }

  #[test]
  fn refuses_malformed_padding() {
    assert!(unpad(&[]).is_err());
    assert!(unpad(&[0, 0, 0]).is_err());
    assert!(unpad(&[0, 0, 0, 5, 1, 2]).is_err(), "length beyond the end");
    let mut padded = pad(b"abc").unwrap();
    let last = padded.len() - 1;
    padded[last] = 1;
    assert!(unpad(&padded).is_err(), "non-zero filler");
  }
}
