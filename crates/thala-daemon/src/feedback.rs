//! Bounded text shared by gate harvest and repair prompts. Nothing is added to the wire format.
use std::collections::BTreeMap;

/// Observe every byte, including discarded long-line tails. Retain only a bounded PEM
/// label and marker prefix across reader buffers. A malformed/oversized header stays
/// redacted to EOF rather than allocating an unbounded label or exposing key material.
#[derive(Default)]
pub(crate) struct PemStream {
    inside: bool,
    label: Vec<u8>,
    header_dashes: usize,
    invalid_header: bool,
    end: Option<Vec<u8>>,
    pending: Vec<u8>,
}

impl PemStream {
    /// True when any part of this chunk touches a PEM block. The caller conservatively
    /// redacts the entire retained line, even when BEGIN occurs only in its discarded tail.
    pub(crate) fn observe(&mut self, bytes: &[u8]) -> bool {
        // 完整標記及長度至少五的前綴都含五個短橫線，較短的未完成前綴必以短橫線結尾。
        if self.pending.is_empty()
            && (!self.inside || self.end.is_some())
            && !bytes.ends_with(b"-")
            && memchr::memmem::find(bytes, b"-----").is_none()
        {
            return self.inside;
        }
        let mut sensitive = self.inside;
        for &byte in bytes {
            if !self.inside {
                if Self::marker(&mut self.pending, b"-----BEGIN ", byte) {
                    self.inside = true;
                    sensitive = true;
                }
            } else if let Some(end) = &self.end {
                if Self::marker(&mut self.pending, end, byte) {
                    self.inside = false;
                    self.end = None;
                    self.label.clear();
                    self.header_dashes = 0;
                }
            } else if !self.invalid_header {
                if byte == b'-' && !self.label.is_empty() {
                    self.header_dashes += 1;
                    if self.header_dashes == 5 {
                        let mut end = b"-----END ".to_vec();
                        end.extend_from_slice(&self.label);
                        end.extend_from_slice(b"-----");
                        self.end = Some(end);
                    }
                } else if self.header_dashes == 0
                    && (byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ')
                    && self.label.len() < 128
                {
                    self.label.push(byte);
                } else {
                    self.invalid_header = true;
                }
            }
        }
        sensitive
    }

    fn marker(pending: &mut Vec<u8>, marker: &[u8], byte: u8) -> bool {
        pending.push(byte);
        // Keep the longest suffix which can still form a marker, including overlapping
        // runs of '-' and markers split at any reader/retention boundary.
        while !marker.starts_with(pending) {
            pending.remove(0);
        }
        if pending.len() == marker.len() {
            pending.clear();
            true
        } else {
            false
        }
    }
}

/// Same credential values and token/PEM patterns as thala-ctl m5 watch (plus API key patterns
/// already used by m5 preflight). Scrub before truncation so a token cannot leak a prefix.
pub(crate) fn scrub(text: &str, environment: &BTreeMap<String, String>) -> String {
    scrub_stream(text, environment, &BTreeMap::new(), &mut None)
}

/// Carry PEM state across bounded log lines, including lines discarded by the findings parser.
/// Unterminated blocks redact the remaining stream rather than exposing a partial key body.
pub(crate) fn scrub_stream(
    text: &str,
    environment: &BTreeMap<String, String>,
    launch: &BTreeMap<String, String>,
    pem_end: &mut Option<String>,
) -> String {
    let mut output = String::new();
    let mut remaining = text;
    loop {
        if let Some(end) = pem_end.as_ref() {
            let Some(position) = remaining.find(end.as_str()) else {
                output.push_str("[REDACTED]");
                break;
            };
            remaining = &remaining[position + end.len()..];
            output.push_str("[REDACTED]");
            *pem_end = None;
        }
        let Some(start) = remaining.find("-----BEGIN ") else {
            output.push_str(remaining);
            break;
        };
        let label_start = start + "-----BEGIN ".len();
        let count = remaining[label_start..]
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b' ')
            .count();
        if count == 0 || !remaining[label_start + count..].starts_with("-----") {
            output.push_str(&remaining[..label_start]);
            remaining = &remaining[label_start..];
            continue;
        }
        output.push_str(&remaining[..start]);
        *pem_end = Some(format!(
            "-----END {}-----",
            &remaining[label_start..label_start + count]
        ));
        remaining = &remaining[label_start + count + 5..];
    }
    let mut text = output;
    for key in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_API_KEY",
        "VERTEX_API_KEY",
    ] {
        // job 設定覆蓋同名環境值，包括明確給空字串的情況。
        let value = launch.get(key).or_else(|| environment.get(key));
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            text = text.replace(value, "[REDACTED]");
        }
    }
    for (prefix, underscore, minimum, maximum) in [
        ("sk-", true, 4, usize::MAX),
        ("ghp_", false, 4, usize::MAX),
        ("github_pat_", true, 4, usize::MAX),
        ("AIza", true, 35, 35),
        ("AQ.", true, 4, usize::MAX),
    ] {
        let mut offset = 0;
        while let Some(start) = text[offset..].find(prefix).map(|i| i + offset) {
            let tail = start + prefix.len();
            let count = text[tail..]
                .bytes()
                .take(maximum)
                .take_while(|b| {
                    b.is_ascii_alphanumeric()
                        || (underscore && matches!(b, b'_' | b'-'))
                        || (prefix == "AQ." && *b == b'.')
                })
                .count();
            if count >= minimum {
                text.replace_range(start..tail + count, "[REDACTED]");
                offset = start + "[REDACTED]".len();
            } else {
                offset = tail;
            }
        }
    }
    text
}

pub(crate) fn truncate(text: &mut String, bytes: usize) {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::PemStream;

    #[test]
    fn m5_fixpkg_scrub_pem_marker_overlap_and_matching_end() {
        for chunk_size in 1..=32 {
            let mut pem = PemStream::default();
            // Extra dashes exercise overlapping marker prefixes. A different END label
            // cannot expose the following diagnostic-looking body.
            let input = [
                "--------BEGIN ",
                "PRIVATE KEY-----\n-----END OTHER KEY-----\n",
            ]
            .concat();
            for chunk in input.as_bytes().chunks(chunk_size) {
                pem.observe(chunk);
            }
            assert!(pem.observe(b"test SYNTHETIC_BODY ... FAILED\n"));
            let end = ["-----END ", "PRIVATE KEY-----"].concat();
            for chunk in end.as_bytes().chunks(chunk_size) {
                assert!(pem.observe(chunk));
            }
            assert!(!pem.observe(b"\ntest visible ... FAILED\n"));
            // A second block must not reuse the first label or marker prefix.
            for chunk in b"-----BEGIN CERTIFICATE-----\n".chunks(chunk_size) {
                pem.observe(chunk);
            }
            assert!(pem.observe(b"SYNTHETIC_CERTIFICATE_BODY\n"));
            assert!(pem.observe(b"-----END CERTIFICATE-----\n"));
            assert!(!pem.observe(b"visible again\n"));
        }
    }

    #[test]
    fn m5_fixpkg_scrub_pem_header_memory_is_bounded_and_fail_closed() {
        for label_len in [128, 129, 1024 * 1024] {
            let mut pem = PemStream::default();
            assert!(pem.observe(b"-----BEGIN "));
            for _ in 0..label_len {
                assert!(pem.observe(b"A"));
                assert!(pem.label.len() <= 128);
                assert!(pem.pending.len() <= 142);
            }
            assert!(pem.observe(b"-----\n"));
            let end = format!("-----END {}-----\n", "A".repeat(128));
            assert!(pem.observe(end.as_bytes()));
            assert_eq!(pem.observe(b"test after ... FAILED\n"), label_len > 128);
        }
        let mut malformed = PemStream::default();
        assert!(malformed.observe(b"-----BEGIN invalid label-----\n"));
        assert!(malformed.observe(b"test hidden ... FAILED\n"));
    }
}
