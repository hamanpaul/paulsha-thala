//! Bounded text shared by gate harvest and repair prompts. Nothing is added to the wire format.
use std::collections::BTreeMap;

/// Same credential values and token/PEM patterns as thala-ctl m5 watch (plus API key patterns
/// already used by m5 preflight). Scrub before truncation so a token cannot leak a prefix.
pub(crate) fn scrub(text: &str, environment: &BTreeMap<String, String>) -> String {
    scrub_stream(text, environment, &mut None)
}

/// Carry PEM state across bounded log lines, including lines discarded by the findings parser.
/// Unterminated blocks redact the remaining stream rather than exposing a partial key body.
pub(crate) fn scrub_stream(
    text: &str,
    environment: &BTreeMap<String, String>,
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
        if let Some(value) = environment.get(key).filter(|value| !value.is_empty()) {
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
