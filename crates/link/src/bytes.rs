use std::{fmt, ops::Deref};

use base64_simd::STANDARD;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

use crate::{LinkType, Type};

/// Owned bytes encoded as MessagePack binary or as canonical Base64 in JSON.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Bytes(pub Vec<u8>);

impl From<Vec<u8>> for Bytes {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(value: Bytes) -> Self {
        value.0
    }
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        BytesRef(self).serialize(serializer)
    }
}

#[doc(hidden)]
pub struct BytesRef<'a>(pub &'a [u8]);

impl Serialize for BytesRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&STANDARD.encode_to_string(self.0))
        } else {
            serializer.serialize_bytes(self.0)
        }
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BytesVisitor;

        impl de::Visitor<'_> for BytesVisitor {
            type Value = Bytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a canonical, padded standard Base64 string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Bytes, E> {
                STANDARD.decode_to_vec(value).map(Bytes).map_err(E::custom)
            }
        }

        struct BlobVisitor;

        impl de::Visitor<'_> for BlobVisitor {
            type Value = Bytes;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a binary byte string")
            }

            fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes(value.to_vec()))
            }

            fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<Bytes, E> {
                Ok(Bytes(value))
            }
        }

        if deserializer.is_human_readable() {
            deserializer.deserialize_str(BytesVisitor)
        } else {
            deserializer.deserialize_bytes(BlobVisitor)
        }
    }
}

impl LinkType for Bytes {
    fn schema() -> Type {
        Type::Bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{json, serde_json};

    #[test]
    fn bytes_use_canonical_base64_but_vectors_are_still_arrays() {
        for (raw, encoded) in [
            (&[][..], ""),
            (&[0], "AA=="),
            (&[0, 255], "AP8="),
            (&[0, 255, 255], "AP//"),
        ] {
            let bytes = Bytes::from(raw.to_vec());
            assert_eq!(bytes.as_ref(), raw);
            assert_eq!(serde_json::to_value(&bytes).unwrap(), json!(encoded));
            assert_eq!(
                serde_json::from_value::<Bytes>(json!(encoded)).unwrap(),
                bytes
            );
            assert!(Type::Bytes.accepts(&json!(encoded)));
            assert_eq!(Vec::from(bytes), raw);
        }
        assert_eq!(
            serde_json::to_value(vec![0u8, 255]).unwrap(),
            json!([0, 255])
        );
    }

    #[test]
    fn byte_validation_and_decode_reject_noncanonical_input() {
        for value in [
            json!([0, 255]),
            json!(null),
            json!("AP8"),
            json!("AP8=="),
            json!("AA=A"),
            json!("AB=="),
            json!("AP9="),
            json!("AA\n="),
            json!("AA== "),
            json!("AP__"),
            json!(format!("{}AP9=", "AP//".repeat(64))),
        ] {
            assert!(!Type::Bytes.accepts(&value), "{value}");
            assert!(
                serde_json::from_value::<Bytes>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}
