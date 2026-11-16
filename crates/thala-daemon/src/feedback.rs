//! Bounded text shared by gate harvest and repair prompts. Nothing is added to the wire format.
use std::collections::BTreeMap;

/// Same credential values and token/PEM patterns as thala-ctl m5 watch (plus API key patterns
/// already used by m5 preflight). Scrub before truncation so a token cannot leak a prefix.
pub(crate) fn scrub(text: &str, environment: &BTreeMap<String, String>) -> String {
    let mut text = text.to_owned();
    for key in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_API_KEY",
        "VERTEX_API_KEY",
    ] {
        for value in [environment.get(key).cloned(), std::env::var(key).ok()]
            .into_iter()
            .flatten()
            .filter(|value| !value.is_empty())
        {
            text = text.replace(&value, "[REDACTED]");
        }
    }
    for (prefix, underscore, minimum, maximum) in [
        ("sk-", true, 4, usize::MAX),
        ("ghp_", false, 4, usize::MAX),
        ("github_pat_", true, 4, usize::MAX),
        ("AIza", true, 35, 35),
    ] {
        let mut offset = 0;
        while let Some(start) = text[offset..].find(prefix).map(|i| i + offset) {
            let tail = start + prefix.len();
            let count = text[tail..]
                .bytes()
                .take(maximum)
                .take_while(|b| {
                    b.is_ascii_alphanumeric() || (underscore && matches!(b, b'_' | b'-'))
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
    let mut offset = 0;
    while let Some(start) = text[offset..].find("-----BEGIN ").map(|i| i + offset) {
        let tail = start + "-----BEGIN ".len();
        let count = text[tail..]
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b' ')
            .count();
        if count > 0 && text[tail + count..].starts_with("-----") {
            text.replace_range(start..tail + count + 5, "[REDACTED]");
            offset = start + "[REDACTED]".len();
        } else {
            offset = tail;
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
