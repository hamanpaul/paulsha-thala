use serde::de::{self, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest as ShaDigest, Sha256};
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 32]);

impl Serialize for Digest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&hex::encode(self.0))
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct DigestVisitor;

        impl Visitor<'_> for DigestVisitor {
            type Value = Digest;

            fn expecting(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a 64-character hexadecimal digest")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if value.len() != 64
                    || !value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err(E::custom(
                        "digest must be 64 lowercase hexadecimal characters",
                    ));
                }
                let bytes = hex::decode(value).map_err(E::custom)?;
                let bytes: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| E::custom("digest must contain exactly 32 bytes"))?;
                Ok(Digest(bytes))
            }
        }

        deserializer.deserialize_str(DigestVisitor)
    }
}

impl Digest {
    pub fn of<T: Serialize + ?Sized>(value: &T) -> Self {
        let bytes = canonical_json(value);
        let digest = Sha256::digest(bytes);
        Self(digest.into())
    }
}

impl Display for Digest {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

/// Serializes through serde_json's sorted object map (the workspace intentionally does not
/// enable `preserve_order`); the struct-field-order test guards this canonicalization rule.
/// String contents are serialized as-is; line ending bytes are never normalized.
pub fn canonical_json<T: Serialize + ?Sized>(value: &T) -> Vec<u8> {
    let value =
        serde_json::to_value(value).expect("JSON serialization must succeed for domain values");
    serde_json::to_vec(&value).expect("JSON serialization must succeed for domain values")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_object_keys() {
        let value = serde_json::json!({"z": 1, "a": 2});
        assert_eq!(canonical_json(&value), br#"{"a":2,"z":1}"#);
    }

    #[test]
    fn canonical_json_sorts_struct_fields_independent_of_declaration_order() {
        #[derive(Serialize)]
        struct Fields {
            z: u8,
            a: u8,
        }

        assert_eq!(canonical_json(&Fields { z: 1, a: 2 }), br#"{"a":2,"z":1}"#);
    }

    #[test]
    fn canonical_json_preserves_newline_bytes_in_string_values() {
        let lf = "first\nsecond";
        let crlf = "first\r\nsecond";

        let lf_json = canonical_json(&lf);
        let crlf_json = canonical_json(&crlf);

        assert_eq!(lf_json, br#""first\nsecond""#);
        assert_eq!(crlf_json, br#""first\r\nsecond""#);
        assert_eq!(serde_json::from_slice::<String>(&lf_json).unwrap(), lf);
        assert_eq!(serde_json::from_slice::<String>(&crlf_json).unwrap(), crlf);
        assert_ne!(lf_json, crlf_json);
    }

    #[test]
    fn digest_display_is_lowercase_hex() {
        let digest = Digest([0xab; 32]);
        assert_eq!(digest.to_string(), "ab".repeat(32));
    }

    #[test]
    fn digest_serde_uses_hex_strings_and_rejects_invalid_hex() {
        let digest = Digest([0xab; 32]);
        let encoded = serde_json::to_string(&digest).unwrap();
        assert_eq!(encoded, format!("\"{}\"", "ab".repeat(32)));
        assert_eq!(serde_json::from_str::<Digest>(&encoded).unwrap(), digest);
        assert!(serde_json::from_str::<Digest>(&format!("\"{}\"", "gg".repeat(32))).is_err());
        assert!(serde_json::from_str::<Digest>(&format!("\"{}\"", "ab".repeat(31))).is_err());
        assert!(serde_json::from_str::<Digest>(&format!("\"{}\"", "AB".repeat(32))).is_err());
    }

    #[test]
    fn canonical_json_sorts_nested_keys_and_preserves_array_order() {
        // Same values, but the object keys appear in different textual order at every level.
        let keys_forward: serde_json::Value = serde_json::from_str(
            r#"{"outer":{"zeta":1,"alpha":{"inner_a":3,"inner_b":2}},"items":[{"x":2,"y":1},{"k":"second"}]}"#,
        )
        .unwrap();
        let keys_reversed: serde_json::Value = serde_json::from_str(
            r#"{"items":[{"y":1,"x":2},{"k":"second"}],"outer":{"alpha":{"inner_b":2,"inner_a":3},"zeta":1}}"#,
        )
        .unwrap();
        let swapped: serde_json::Value = serde_json::from_str(
            r#"{"items":[{"k":"second"},{"x":2,"y":1}],"outer":{"alpha":{"inner_a":3,"inner_b":2},"zeta":1}}"#,
        )
        .unwrap();

        let expected = br#"{"items":[{"x":2,"y":1},{"k":"second"}],"outer":{"alpha":{"inner_a":3,"inner_b":2},"zeta":1}}"#;
        let swapped_expected = br#"{"items":[{"k":"second"},{"x":2,"y":1}],"outer":{"alpha":{"inner_a":3,"inner_b":2},"zeta":1}}"#;

        assert_eq!(canonical_json(&keys_forward), expected);
        assert_eq!(canonical_json(&keys_reversed), expected);
        assert_eq!(canonical_json(&swapped), swapped_expected);
        assert_ne!(canonical_json(&swapped), canonical_json(&keys_forward));

        let expected_digest = Digest(Sha256::digest(expected).into());
        assert_eq!(Digest::of(&keys_forward), expected_digest);
        assert_eq!(Digest::of(&keys_reversed), expected_digest);
        assert_ne!(Digest::of(&swapped), Digest::of(&keys_forward));
    }
}
