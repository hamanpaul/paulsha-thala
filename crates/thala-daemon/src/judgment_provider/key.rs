//! 金鑰在 daemon 記憶體中的唯一容器（規格 §4.11a、§10.5 第 5、7 點、I-JP3）。
//!
//! 生產呼叫點（物化讀取、curl stdin）在後續 WP14 子任務。此處先交付型別與 daemon 端形狀檢查。

#![cfg_attr(not(test), allow(dead_code))]

use std::fmt;
use std::io::{self, Write};

/// 不 derive Clone／Serialize／Deserialize／Display。Debug 只印遮蔽字樣。
pub(crate) struct JudgmentApiKey(Vec<u8>);

impl JudgmentApiKey {
    /// 去掉單一結尾換行後，必須非空、單行，且整行符合 `[A-Za-z0-9._~+/=-]{16,512}`。
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        if !(16..=512).contains(&body.len()) || !body.iter().copied().all(is_key_byte) {
            return None;
        }
        Some(Self(body.to_vec()))
    }

    /// 恰寫一行 `header = "Authorization: Bearer <key>"` 與結尾換行。
    pub(crate) fn write_curl_header(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(b"header = \"Authorization: Bearer ")?;
        out.write_all(&self.0)?;
        out.write_all(b"\"\n")?;
        Ok(())
    }
}

impl fmt::Debug for JudgmentApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JudgmentApiKey(<redacted>)")
    }
}

impl Drop for JudgmentApiKey {
    fn drop(&mut self) {
        super::hardening::zero_secret(&mut self.0);
    }
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

#[cfg(test)]
mod tests {
    use super::JudgmentApiKey;

    const SENTINEL: &str = "SENTINELabcdefgh1234";

    #[test]
    fn m5_wp14_key_debug_is_redacted() {
        let key = JudgmentApiKey::parse(SENTINEL.as_bytes()).expect("sentinel shape");
        let rendered = format!("{:?}", key);
        assert!(!rendered.contains(SENTINEL), "Debug 印出哨兵：{rendered}");
        assert_eq!(rendered, "JudgmentApiKey(<redacted>)");
    }

    #[test]
    fn m5_wp14_key_shape_rejects_bad_forms() {
        assert!(JudgmentApiKey::parse(b"").is_none());
        assert!(JudgmentApiKey::parse(b"\n").is_none());
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmno").is_none(),
            "15 chars"
        );
        assert!(
            JudgmentApiKey::parse(&vec![b'a'; 513]).is_none(),
            "513 chars"
        );

        assert!(
            JudgmentApiKey::parse(b"abcdefghij klmnop").is_none(),
            "space"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij\"klmnop").is_none(),
            "quote"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij\\klmnop").is_none(),
            "backslash"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij#klmnop").is_none(),
            "hash"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghij;klmnop").is_none(),
            "semicolon"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\nabcdefghijklmnop").is_none(),
            "two lines"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\n\n").is_none(),
            "two trailing newlines"
        );
        assert!(
            JudgmentApiKey::parse(b"abcdefghijklmnop\r\n").is_none(),
            "crlf"
        );
        let mut non_ascii = b"abcdefghijklmnop".to_vec();
        non_ascii.push(0x80);
        assert!(JudgmentApiKey::parse(&non_ascii).is_none(), "non-ascii");

        let sixteen = b"Ab3._~+/=-xyz012";
        assert_eq!(sixteen.len(), 16);
        assert!(JudgmentApiKey::parse(sixteen).is_some(), "16 chars");
        let mut sixteen_newline = sixteen.to_vec();
        sixteen_newline.push(b'\n');
        assert!(
            JudgmentApiKey::parse(&sixteen_newline).is_some(),
            "single trailing newline"
        );

        let mut five_twelve = Vec::new();
        while five_twelve.len() < 512 {
            five_twelve.extend_from_slice(sixteen);
        }
        five_twelve.truncate(512);
        assert_eq!(five_twelve.len(), 512);
        assert!(
            five_twelve
                .iter()
                .all(|byte| is_allowed_key_byte_for_test(*byte)),
            "512-char fixture must stay inside the charset"
        );
        assert!(JudgmentApiKey::parse(&five_twelve).is_some(), "512 chars");
    }

    #[test]
    fn m5_wp14_key_curl_header_exact_line() {
        let key = JudgmentApiKey::parse(SENTINEL.as_bytes()).expect("sentinel shape");
        let mut out = Vec::new();
        key.write_curl_header(&mut out).expect("write");
        let expected = b"header = \"Authorization: Bearer SENTINELabcdefgh1234\"\n";
        assert_eq!(out, expected);
        assert_eq!(out.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert!(out.ends_with(b"\n"));
    }

    fn is_allowed_key_byte_for_test(byte: u8) -> bool {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
    }
}
