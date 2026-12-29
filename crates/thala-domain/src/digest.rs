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
        serializer.serialize_str(self.encode(&mut [0; 64]))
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
                Digest::from_lower_hex(value)
                    .ok_or_else(|| E::custom("digest must be 64 lowercase hexadecimal characters"))
            }
        }

        deserializer.deserialize_str(DigestVisitor)
    }
}

impl Digest {
    const HEX: &'static [u8; 16] = b"0123456789abcdef";

    pub fn of<T: Serialize + ?Sized>(value: &T) -> Self {
        Self::of_canonical_bytes(&canonical_json(value))
    }

    /// 與對整個切片呼叫 `Digest::of` 相同。按原順序編碼，每次只保留一個元素的 JSON。
    pub fn of_slice<T: Serialize>(values: &[T]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"[");
        let mut bytes = Vec::with_capacity(128);
        for (index, value) in values.iter().enumerate() {
            bytes.clear();
            if index != 0 {
                bytes.push(b',');
            }
            append_canonical_json(&mut bytes, value);
            hash.update(&bytes);
        }
        hash.update(b"]");
        Self(hash.finalize().into())
    }

    pub(crate) fn of_canonical_bytes(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    /// 直接解析資料庫或 JSON 使用的 64 個小寫十六進位字元。
    pub fn from_lower_hex(value: &str) -> Option<Self> {
        // 每個十六進位字元對應 0..=15。其他輸入標為 0xff，任一字元不符就拒絕整筆。
        const DIGITS: [u8; 256] = {
            let mut digits = [0xff; 256];
            let mut i = 0;
            while i < 16 {
                digits[Digest::HEX[i] as usize] = i as u8;
                i += 1;
            }
            digits
        };
        if value.len() != 64 {
            return None;
        }
        let mut bytes = [0; 32];
        for (out, pair) in bytes.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
            let hi = DIGITS[usize::from(pair[0])];
            let lo = DIGITS[usize::from(pair[1])];
            if hi | lo == 0xff {
                return None;
            }
            *out = hi << 4 | lo;
        }
        Some(Self(bytes))
    }

    /// 與 Display 完全相同的 64 個小寫十六進位字元，不配置暫存字串。
    pub fn matches_hex(&self, expected: &str) -> bool {
        self.encode_bytes(&mut [0; 64]) == expected.as_bytes()
    }

    fn encode<'a>(&self, buffer: &'a mut [u8; 64]) -> &'a str {
        std::str::from_utf8(self.encode_bytes(buffer)).expect("十六進位字元均為 ASCII")
    }

    fn encode_bytes<'a>(&self, buffer: &'a mut [u8; 64]) -> &'a [u8; 64] {
        const PAIRS: [[u8; 2]; 256] = {
            let mut pairs = [[0; 2]; 256];
            let mut i = 0;
            while i < pairs.len() {
                pairs[i] = [Digest::HEX[i >> 4], Digest::HEX[i & 0x0f]];
                i += 1;
            }
            pairs
        };
        for (&byte, pair) in self.0.iter().zip(buffer.chunks_exact_mut(2)) {
            pair.copy_from_slice(&PAIRS[usize::from(byte)]);
        }
        buffer
    }
}

impl Display for Digest {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.encode(&mut [0; 64]))
    }
}

/// Serializes through serde_json's sorted object map (the workspace intentionally does not
/// enable `preserve_order`); the struct-field-order test guards this canonicalization rule.
/// String contents are serialized as-is; line ending bytes are never normalized.
pub fn canonical_json<T: Serialize + ?Sized>(value: &T) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(128);
    append_canonical_json(&mut bytes, value);
    bytes
}

/// 同時需要保存 JSON 和摘要時，讓兩者使用同一份編碼。
pub fn canonical_json_with_digest<T: Serialize + ?Sized>(value: &T) -> (Vec<u8>, Digest) {
    let bytes = canonical_json(value);
    let digest = Digest::of_canonical_bytes(&bytes);
    (bytes, digest)
}

pub(crate) fn append_canonical_json<T: Serialize + ?Sized>(bytes: &mut Vec<u8>, value: &T) {
    let value =
        serde_json::to_value(value).expect("JSON serialization must succeed for domain values");
    serde_json::to_writer(bytes, &value)
        .expect("JSON serialization must succeed for domain values");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowercase_hex_round_trip_covers_every_byte_and_rejects_other_characters() {
        for start in (0..256).step_by(32) {
            let value = Digest(std::array::from_fn(|i| (start + i) as u8));
            let text = hex::encode(value.0);
            assert_eq!(Digest::from_lower_hex(&text), Some(value));
            assert!(value.matches_hex(&text));
            assert!(!value.matches_hex(&text[..63]));
            assert!(!value.matches_hex(&(text.clone() + "0")));
            assert_eq!(
                serde_json::from_str::<Digest>(&format!("\"{text}\"")).unwrap(),
                value
            );
        }
        for bad in ["Z", "G", "A", "fF", ":", "/", "\n", "臺", "🙂"] {
            let mut text = "0".repeat(64 - bad.len());
            text.push_str(bad);
            assert_eq!(Digest::from_lower_hex(&text), None);
        }
    }

    #[test]
    fn lowercase_hex_checks_both_digits_at_every_position() {
        let mut input = [b'0'; 64];
        for position in 0..input.len() {
            for byte in 0..=127 {
                input[position] = byte;
                let parsed = Digest::from_lower_hex(std::str::from_utf8(&input).unwrap());
                if byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) {
                    assert_eq!(parsed.unwrap().to_string().as_bytes(), &input);
                } else {
                    assert_eq!(parsed, None);
                }
            }
            input[position] = b'0';
        }
    }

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
    fn slice_digest_matches_canonical_arrays() {
        use serde_json::json;
        let values = [
            json!({"z":42,"a":[true, false, null, {"value": "引號\"\r\n\0"}]}),
            json!([]),
            json!({"b": "長".repeat(100_000), "a": -1}),
            json!(u64::MAX),
        ];
        for first in 0..=values.len() {
            for end in first..=values.len() {
                let part = &values[first..end];
                assert_eq!(Digest::of_slice(part), Digest::of(part));
            }
        }
        let bytes = (0..=255u8).collect::<Vec<_>>();
        assert_eq!(Digest::of_slice(&bytes), Digest::of(&bytes));
    }

    #[test]
    fn digest_display_is_lowercase_hex() {
        let digest = Digest([0xab; 32]);
        assert_eq!(digest.to_string(), "ab".repeat(32));
    }

    #[test]
    fn digest_matches_only_its_canonical_display() {
        let digest = Digest([0xab; 32]);
        assert!(digest.matches_hex(&digest.to_string()));
        for value in [
            "AB".repeat(32),
            "ab".repeat(31),
            "ab".repeat(33),
            String::new(),
        ] {
            assert!(!digest.matches_hex(&value));
        }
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
}
