use serde::{Deserialize, Serialize};
use sha2::{Digest as ShaDigest, Sha256};
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Digest(pub [u8; 32]);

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
}
