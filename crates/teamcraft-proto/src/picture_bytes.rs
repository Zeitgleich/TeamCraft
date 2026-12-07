//! Picture bytes (thumbnails, link preview pictures) in the JSON between a client's core and its UI,
//! for `#[serde(with = "teamcraft_proto::picture_bytes")]` on an `Option<Vec<u8>>` (#2659).
//!
//! Written as standard base64. Read from base64 or from the array of numbers serde writes for bytes
//! by default, which earlier builds sent: a UI and a core of different builds still understand each
//! other, and so does JSON kept from before. As numbers, an album's thumbnails were about 4 MB per
//! read of its message, 2.7 times their base64, and slow to parse on every platform. Formats that
//! aren't human-readable keep serde's own form for bytes.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Bytes reserved up front for an array of numbers, whatever length it claims.
const MAX_PREALLOCATED_BYTES: usize = 64 * 1024;

/// Writes the bytes as base64 (or `null`).
pub fn serialize<S: Serializer>(value: &Option<Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error> {
  if !serializer.is_human_readable() {
    return value.serialize(serializer);
  }
  match value {
    Some(bytes) => serializer.serialize_some(&STANDARD.encode(bytes)),
    None => serializer.serialize_none(),
  }
}

/// Reads base64, an array of numbers, or `null`.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error> {
  if !deserializer.is_human_readable() {
    return Option::<Vec<u8>>::deserialize(deserializer);
  }
  deserializer.deserialize_option(MaybeBytesVisitor)
}

/// `null` or picture bytes.
struct MaybeBytesVisitor;

/// Picture bytes in either form.
struct BytesVisitor;

impl<'de> Visitor<'de> for MaybeBytesVisitor {
  type Value = Option<Vec<u8>>;

  fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("picture bytes as base64 or an array of numbers, or null")
  }

  fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
    Ok(None)
  }

  fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
    Ok(None)
  }

  fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
    deserializer.deserialize_any(BytesVisitor).map(Some)
  }
}

impl<'de> Visitor<'de> for BytesVisitor {
  type Value = Vec<u8>;

  fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("picture bytes as base64 or an array of numbers")
  }

  fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
    STANDARD.decode(v).map_err(E::custom)
  }

  fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
    Ok(v.to_vec())
  }

  fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
    Ok(v)
  }

  fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
    let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(MAX_PREALLOCATED_BYTES));
    while let Some(byte) = seq.next_element::<u8>()? {
      bytes.push(byte);
    }
    Ok(bytes)
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[derive(Debug, PartialEq, Serialize, Deserialize)]
  struct Picture {
    #[serde(default, with = "super", skip_serializing_if = "Option::is_none")]
    maybe_thumbnail: Option<Vec<u8>>,
  }

  #[test]
  fn bytes_are_written_as_base64() {
    let picture = Picture {
      maybe_thumbnail: Some(vec![255, 216, 0, 1]),
    };
    assert_eq!(
      serde_json::to_value(&picture).unwrap(),
      json!({ "maybe_thumbnail": "/9gAAQ==" })
    );
    assert_eq!(
      serde_json::to_value(Picture {
        maybe_thumbnail: None
      })
      .unwrap(),
      json!({})
    );
  }

  #[test]
  fn base64_and_the_old_numbers_read_alike() {
    let from_base64: Picture = serde_json::from_str(r#"{"maybe_thumbnail":"/9gAAQ=="}"#).unwrap();
    let from_numbers: Picture = serde_json::from_str(r#"{"maybe_thumbnail":[255,216,0,1]}"#).unwrap();
    assert_eq!(from_base64.maybe_thumbnail, Some(vec![255, 216, 0, 1]));
    assert_eq!(from_base64, from_numbers);
    let from_value: Picture = serde_json::from_value(json!({ "maybe_thumbnail": [1, 2] })).unwrap();
    assert_eq!(from_value.maybe_thumbnail, Some(vec![1, 2]));
  }

  #[test]
  fn missing_null_and_empty_pictures() {
    let missing: Picture = serde_json::from_str("{}").unwrap();
    let null: Picture = serde_json::from_str(r#"{"maybe_thumbnail":null}"#).unwrap();
    let empty: Picture = serde_json::from_str(r#"{"maybe_thumbnail":""}"#).unwrap();
    assert_eq!(missing.maybe_thumbnail, None);
    assert_eq!(null.maybe_thumbnail, None);
    assert_eq!(empty.maybe_thumbnail, Some(Vec::new()));
  }

  #[test]
  fn malformed_pictures_are_refused() {
    assert!(serde_json::from_str::<Picture>(r#"{"maybe_thumbnail":"not base64!"}"#).is_err());
    assert!(serde_json::from_str::<Picture>(r#"{"maybe_thumbnail":[256]}"#).is_err());
    assert!(serde_json::from_str::<Picture>(r#"{"maybe_thumbnail":[-1]}"#).is_err());
    assert!(serde_json::from_str::<Picture>(r#"{"maybe_thumbnail":{"a":1}}"#).is_err());
    assert!(serde_json::from_str::<Picture>(r#"{"maybe_thumbnail":12}"#).is_err());
  }
}
