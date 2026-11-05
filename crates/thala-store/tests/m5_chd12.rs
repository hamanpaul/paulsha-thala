use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Clone, Debug)]
struct Token {
    text: String,
    start: usize,
}

fn quoted_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor = (cursor + 2).min(bytes.len());
        } else if bytes[cursor] == quote {
            return Some(cursor + 1);
        } else {
            cursor += 1;
        }
    }
    None
}

fn raw_string_end(bytes: &[u8], start: usize, prefix_len: usize) -> Option<usize> {
    let mut quote = start + prefix_len;
    while quote < bytes.len() && bytes[quote] == b'#' {
        quote += 1;
    }
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let hashes = quote - start - prefix_len;
    let mut cursor = quote + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes
                .get(cursor + 1..cursor + 1 + hashes)
                .is_some_and(|closing| closing.iter().all(|byte| *byte == b'#'))
        {
            return Some(cursor + 1 + hashes);
        }
        cursor += 1;
    }
    None
}

fn lex(source: &str) -> Result<Vec<Token>, usize> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
            continue;
        }
        if bytes[cursor..].starts_with(b"//") {
            cursor = bytes[cursor..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| cursor + offset + 1);
            continue;
        }
        if bytes[cursor..].starts_with(b"/*") {
            let start = cursor;
            let mut depth = 1usize;
            cursor += 2;
            while cursor < bytes.len() && depth > 0 {
                if bytes[cursor..].starts_with(b"/*") {
                    depth += 1;
                    cursor += 2;
                } else if bytes[cursor..].starts_with(b"*/") {
                    depth -= 1;
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            if depth != 0 {
                return Err(start);
            }
            continue;
        }

        let start = cursor;
        let raw_prefix = if bytes[cursor..].starts_with(b"br") || bytes[cursor..].starts_with(b"cr")
        {
            Some(2)
        } else if bytes[cursor..].starts_with(b"r") {
            Some(1)
        } else {
            None
        };
        if let Some(prefix_len) = raw_prefix {
            if let Some(end) = raw_string_end(bytes, cursor, prefix_len) {
                cursor = end;
                tokens.push(Token {
                    text: source[start..cursor].to_owned(),
                    start,
                });
                continue;
            }
        }

        let ordinary_string = bytes[cursor] == b'"'
            || ((bytes[cursor] == b'b' || bytes[cursor] == b'c')
                && bytes.get(cursor + 1) == Some(&b'"'));
        if ordinary_string {
            let quote = if bytes[cursor] == b'"' {
                cursor
            } else {
                cursor + 1
            };
            cursor = quoted_end(bytes, quote, b'"').ok_or(start)?;
            tokens.push(Token {
                text: source[start..cursor].to_owned(),
                start,
            });
            continue;
        }

        let byte_char = bytes[cursor] == b'b' && bytes.get(cursor + 1) == Some(&b'\'');
        if byte_char || bytes[cursor] == b'\'' {
            let quote = if byte_char { cursor + 1 } else { cursor };
            if let Some(end) = char_literal_end(bytes, quote) {
                cursor = end;
                tokens.push(Token {
                    text: source[start..cursor].to_owned(),
                    start,
                });
                continue;
            }
        }

        if bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_' {
            cursor += 1;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
            {
                cursor += 1;
            }
        } else if bytes[cursor].is_ascii() {
            cursor += 1;
        } else {
            let width = source[cursor..]
                .chars()
                .next()
                .expect("cursor is on a character boundary")
                .len_utf8();
            cursor += width;
        }
        tokens.push(Token {
            text: source[start..cursor].to_owned(),
            start,
        });
    }
    Ok(tokens)
}

fn char_literal_end(bytes: &[u8], quote: usize) -> Option<usize> {
    let after = quote + 1;
    if bytes.get(after) == Some(&b'\\') {
        let mut cursor = after + 1;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\\' {
                cursor = (cursor + 2).min(bytes.len());
            } else if bytes[cursor] == b'\'' {
                return Some(cursor + 1);
            } else {
                cursor += 1;
            }
        }
        return None;
    }
    std::str::from_utf8(bytes.get(after..)?)
        .ok()?
        .chars()
        .next()
        .and_then(|ch| {
            let end = after + ch.len_utf8();
            (bytes.get(end) == Some(&b'\'')).then_some(end + 1)
        })
}

fn delimiter_pairs(tokens: &[Token]) -> Result<Vec<Option<usize>>, usize> {
    let mut pairs = vec![None; tokens.len()];
    let mut stack: Vec<(usize, &str)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token.text.as_str() {
            "{" | "(" | "[" => stack.push((index, token.text.as_str())),
            "}" | ")" | "]" => {
                let Some((opening, kind)) = stack.pop() else {
                    return Err(token.start);
                };
                let expected = match kind {
                    "{" => "}",
                    "(" => ")",
                    "[" => "]",
                    _ => unreachable!(),
                };
                if token.text != expected {
                    return Err(token.start);
                }
                pairs[opening] = Some(index);
            }
            _ => {}
        }
    }
    stack
        .last()
        .map_or(Ok(pairs), |(index, _)| Err(tokens[*index].start))
}

fn compact(tokens: &[Token], range: std::ops::Range<usize>) -> String {
    tokens[range]
        .iter()
        .map(|token| token.text.as_str())
        .collect()
}

fn is_default_path(value: &str) -> bool {
    value == "Default::default()" || value == "std::default::Default::default()"
}

fn is_empty_allowlisted_field(name: &str, value: &str) -> bool {
    if is_default_path(value) {
        return true;
    }
    match name {
        "child_spawns" => matches!(
            value,
            "Vec::new()"
                | "std::vec::Vec::new()"
                | "Vec::default()"
                | "std::vec::Vec::default()"
                | "vec![]"
        ),
        "child_claim_allowance" | "spawn_record" => matches!(
            value,
            "None"
                | "Option::None"
                | "std::option::Option::None"
                | "Option::default()"
                | "std::option::Option::default()"
        ),
        "child_inputs" | "child_outputs" => matches!(
            value,
            "BTreeMap::new()"
                | "std::collections::BTreeMap::new()"
                | "BTreeMap::default()"
                | "std::collections::BTreeMap::default()"
        ),
        _ => false,
    }
}

fn is_struct_literal(tokens: &[Token], opening: usize) -> bool {
    opening > 0
        && (tokens[opening - 1].text == ">"
            || tokens[opening - 1]
                .text
                .chars()
                .next()
                .is_some_and(|character| character == '_' || character.is_alphabetic()))
}

fn field_edits_to_ignore(tokens: &[Token], pairs: &[Option<usize>]) -> Vec<bool> {
    let mut ignored = vec![false; tokens.len()];
    for (opening, token) in tokens.iter().enumerate() {
        if token.text != "{" || !is_struct_literal(tokens, opening) {
            continue;
        }
        let Some(closing) = pairs[opening] else {
            continue;
        };
        let mut start = opening + 1;
        while start < closing {
            let mut end = start;
            while end < closing {
                if let Some(nested_end) = pairs[end] {
                    end = nested_end + 1;
                } else if tokens[end].text == "," {
                    break;
                } else {
                    end += 1;
                }
            }
            if start + 1 < end && tokens[start + 1].text == ":" {
                let name = tokens[start].text.as_str();
                let allowed = matches!(
                    name,
                    "child_spawns"
                        | "child_claim_allowance"
                        | "child_inputs"
                        | "child_outputs"
                        | "spawn_record"
                );
                if allowed && is_empty_allowlisted_field(name, &compact(tokens, start + 2..end)) {
                    ignored[start..end].fill(true);
                    if end < closing && end + 1 < closing {
                        ignored[end] = true;
                    }
                }
            }
            if end == closing {
                break;
            }
            start = end + 1;
        }
    }
    ignored
}

fn significant_tokens(
    source_tokens: &[Token],
    pairs: &[Option<usize>],
    ignored: &[bool],
) -> Vec<(String, usize)> {
    let mut significant = Vec::new();
    for (index, token) in source_tokens.iter().enumerate() {
        if ignored[index] {
            continue;
        }
        if token.text == "," {
            let nearest_group = pairs
                .iter()
                .enumerate()
                .filter_map(|(opening, closing)| {
                    closing
                        .filter(|closing| opening < index && index < *closing)
                        .map(|closing| (opening, closing))
                })
                .max_by_key(|(opening, _)| *opening);
            if let Some((_, closing)) = nearest_group.filter(|(opening, _)| {
                source_tokens[*opening].text == "{" && is_struct_literal(source_tokens, *opening)
            }) {
                let next = (index + 1..source_tokens.len()).find(|next| !ignored[*next]);
                if let Some(next) = next {
                    if source_tokens[next].text == "}" && next == closing {
                        continue;
                    }
                    if source_tokens[next].text == ","
                        && (index + 1..next).any(|skipped| ignored[skipped])
                    {
                        continue;
                    }
                }
            }
        }
        significant.push((token.text.clone(), token.start));
    }
    significant
}

fn additive_field_violations(old: &str, new: &str) -> Vec<usize> {
    let old_tokens = match lex(old) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let new_tokens = match lex(new) {
        Ok(tokens) => tokens,
        Err(position) => return vec![position],
    };
    let old_pairs = match delimiter_pairs(&old_tokens) {
        Ok(pairs) => pairs,
        Err(position) => return vec![position],
    };
    let new_pairs = match delimiter_pairs(&new_tokens) {
        Ok(pairs) => pairs,
        Err(position) => return vec![position],
    };
    let old_ignored = vec![false; old_tokens.len()];
    let new_ignored = field_edits_to_ignore(&new_tokens, &new_pairs);
    let before = significant_tokens(&old_tokens, &old_pairs, &old_ignored);
    let after = significant_tokens(&new_tokens, &new_pairs, &new_ignored);
    let mismatch = before
        .iter()
        .zip(&after)
        .position(|(left, right)| left.0 != right.0)
        .or_else(|| (before.len() != after.len()).then_some(before.len().min(after.len())));
    mismatch.map_or_else(Vec::new, |index| {
        vec![after
            .get(index)
            .map_or(new.len(), |(_, position)| *position)]
    })
}

#[test]
fn m5_chd12_guard_accepts_only_empty_additive_fields() {
    let old = "fn legacy() {\n    let facts = ClaimFacts {\n        claim: Claim { nested: Some(1) },\n        children: vec![Child { name: \"x\" }],\n    };\n    let text = r##\"ClaimFacts { child_spawns: vec![fake] }\"##;\n    // child_inputs: BTreeMap::from([(\"fake\", 1)]),\n    let authorization = Authorization { git: allowed(), };\n    let input = InputManifest { seed: seeds(), };\n    assert_eq!(facts.claim.nested, Some(1));\n    assert_eq!(text, text);\n}\n";
    let old = old.replace('\n', "\r\n");
    let new = old
        .replace(
            "        children: vec![Child { name: \"x\" }],\r\n",
            "        children: vec![Child { name: \"x\" }],\r\n        child_spawns: std::vec::Vec::new(),\r\n        spawn_record: Default::default(),\r\n        child_outputs: BTreeMap::default(),\r\n",
        )
        .replace(
            "Authorization { git: allowed(), }",
            "Authorization { git: allowed(), child_claim_allowance: std::option::Option::None, }",
        )
        .replace(
            "InputManifest { seed: seeds(), }",
            "InputManifest { seed: seeds(), child_inputs: std::collections::BTreeMap::new(), }",
        );

    let violations = additive_field_violations(&old, &new);
    assert!(
        violations.is_empty(),
        "mechanical empty fields, nested delimiters, CRLF, and lookalike text must pass: {:?}; context={:?}",
        violations,
        violations.first().map(|position| {
            let start = position.saturating_sub(12);
            &new[start..new.len().min(position + 20)]
        })
    );

    let old = "fn same_line() { let facts = Facts { value: 1 }; assert_eq!(facts.value, 1); }";
    let new = "fn same_line() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert_eq!(facts.value, 1); }";
    assert!(additive_field_violations(old, new).is_empty());
}

#[test]
fn m5_chd12_guard_rejects_changed_expectation_and_removed_assertion() {
    let old = "#[test]\nfn legacy() { assert_eq!(answer(), 42); assert!(ready); }";
    let changed = "#[test]\nfn legacy() { let facts = Facts { child_spawns: Vec::new() }; assert_eq!(answer(), 43); assert!(ready); }";
    let removed = "#[test]\nfn legacy() { let facts = Facts { child_spawns: Vec::new() }; assert_eq!(answer(), 42); }";

    assert!(
        !additive_field_violations(old, changed).is_empty(),
        "changed expected value was not reported"
    );
    assert!(
        !additive_field_violations(old, removed).is_empty(),
        "removed assertion was not reported"
    );

    let old = "fn legacy() { let facts = Facts { value: 1, preserved: true }; assert!(facts.value == 1); }";
    let removed_field = "fn legacy() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert!(facts.value == 1); }";
    assert!(
        !additive_field_violations(old, removed_field).is_empty(),
        "removed pre-existing field was not reported"
    );
}

#[test]
fn m5_chd12_guard_rejects_nonempty_or_disguised_field_edit() {
    let old = "fn legacy() { let facts = Facts { value: 1 }; assert_eq!(facts.value, 1); }";
    let invalid = [
        "fn legacy() { let facts = Facts { value: 1, child_spawns: vec![spawn()] }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_inputs: BTreeMap::from([(name, candidate)]) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_outputs: BTreeMap::from([(claim, candidate)]) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_claim_allowance: Some(allowance()) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, spawn_record: Some(spawn()) }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_spawns: { assert_eq!(1, 1); Vec::new() } }; assert_eq!(facts.value, 1); }",
        "fn legacy() { let facts = Facts { value: 1, child_spawns: Vec::new() }; assert_eq!(facts.value, 2); }",
    ];

    for new in invalid {
        assert!(
            !additive_field_violations(old, new).is_empty(),
            "unapproved edit was not reported: {new}"
        );
    }
}

/// Fixed F-CHD12 baseline. Absence fails; callers do not substitute `HEAD`.
const F_CHD12_BASELINE_REVISION: &str = "e5a90d9";

const LEGACY_PATH: &str = "crates/demo/src/legacy.rs";
const GONE_PATH: &str = "crates/demo/src/gone.rs";
const LEGACY_BASELINE: &str = "fn legacy() {\n    assert_eq!(answer(), 42);\n}\n";
const LEGACY_HEAD: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 42);\n}\n";
const LEGACY_STAGED: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 43);\n}\n";
const LEGACY_DISK: &str = "fn legacy() {\n    let facts = Facts { child_spawns: Vec::new() };\n    assert_eq!(answer(), 44);\n}\n";
const GONE_BASELINE: &str = "fn gone() {\n    assert!(ready);\n}\n";

/// Original Rust text for one `crates/**/*.rs` path, ready for a later `mod` / `include` parse.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CrateSource {
    relative_path: String,
    baseline_text: String,
    candidate: CandidateSource,
}

/// On-disk candidate. `Missing` is a deleted path, not an empty file.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CandidateSource {
    Text(String),
    Missing,
}

#[derive(Debug)]
enum SourceLoadError {
    MissingBaseline { revision: String, detail: String },
    EmptySourceSet { revision: String, detail: String },
    Read { path: String, detail: String },
    Worktree { detail: String },
}

impl std::fmt::Display for SourceLoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBaseline { revision, detail } => {
                write!(formatter, "missing baseline {revision}: {detail}")
            }
            Self::EmptySourceSet { revision, detail } => {
                write!(
                    formatter,
                    "empty source set for baseline {revision}: {detail}"
                )
            }
            Self::Read { path, detail } => {
                write!(formatter, "source read failed for {path}: {detail}")
            }
            Self::Worktree { detail } => write!(formatter, "worktree check failed: {detail}"),
        }
    }
}

impl std::error::Error for SourceLoadError {}

fn git_output(root: &Path, args: &[&str]) -> Result<Output, SourceLoadError> {
    Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|err| SourceLoadError::Worktree {
            detail: format!("failed to spawn git {}: {err}", args.join(" ")),
        })
}

fn decode_utf8(bytes: Vec<u8>, label: &str) -> Result<String, String> {
    String::from_utf8(bytes)
        .map_err(|err| format!("{label} is not utf-8: {err}; bytes: {:?}", err.as_bytes()))
}

fn git_failure(command: &str, status: Option<i32>, stderr: &str) -> String {
    format!("git {command} exited {status:?}; stderr: {stderr}")
}

fn canonicalize_path(path: &Path) -> Result<PathBuf, SourceLoadError> {
    path.canonicalize()
        .map_err(|err| SourceLoadError::Worktree {
            detail: format!("failed to canonicalize path: {err}"),
        })
}

fn confirm_worktree(root: &Path) -> Result<(), SourceLoadError> {
    let inside = git_output(root, &["rev-parse", "--is-inside-work-tree"])?;
    let inside_stderr =
        match decode_utf8(inside.stderr, "git rev-parse --is-inside-work-tree stderr") {
            Ok(text) => text,
            Err(detail) => return Err(SourceLoadError::Worktree { detail }),
        };
    if !inside.status.success() {
        return Err(SourceLoadError::Worktree {
            detail: git_failure(
                "rev-parse --is-inside-work-tree",
                inside.status.code(),
                &inside_stderr,
            ),
        });
    }
    let inside_stdout = decode_utf8(inside.stdout, "git rev-parse --is-inside-work-tree stdout")
        .map_err(|detail| SourceLoadError::Worktree { detail })?;
    if inside_stdout.trim() != "true" {
        return Err(SourceLoadError::Worktree {
            detail: format!(
                "git rev-parse --is-inside-work-tree returned {inside_stdout:?}; stderr: {inside_stderr}"
            ),
        });
    }

    let top = git_output(root, &["rev-parse", "--show-toplevel"])?;
    let top_stderr = match decode_utf8(top.stderr, "git rev-parse --show-toplevel stderr") {
        Ok(text) => text,
        Err(detail) => return Err(SourceLoadError::Worktree { detail }),
    };
    if !top.status.success() {
        return Err(SourceLoadError::Worktree {
            detail: git_failure("rev-parse --show-toplevel", top.status.code(), &top_stderr),
        });
    }
    let top_stdout = decode_utf8(top.stdout, "git rev-parse --show-toplevel stdout")
        .map_err(|detail| SourceLoadError::Worktree { detail })?;
    if top_stdout.trim().is_empty() {
        return Err(SourceLoadError::Worktree {
            detail: format!(
                "git rev-parse --show-toplevel returned an empty path; stderr: {top_stderr}"
            ),
        });
    }
    let root_canon = canonicalize_path(root)?;
    let top_canon = canonicalize_path(Path::new(top_stdout.trim()))?;
    if root_canon != top_canon {
        return Err(SourceLoadError::Worktree {
            detail: "path is not the git worktree root".to_owned(),
        });
    }
    Ok(())
}

fn repository_root() -> Result<PathBuf, SourceLoadError> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let Some(root) = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
    else {
        return Err(SourceLoadError::Worktree {
            detail: "CARGO_MANIFEST_DIR does not have two parents".to_owned(),
        });
    };
    confirm_worktree(&root)?;
    let manifest_canon = canonicalize_path(&manifest_dir)?;
    let root_canon = canonicalize_path(&root)?;
    if manifest_canon.parent().and_then(Path::parent) != Some(root_canon.as_path()) {
        return Err(SourceLoadError::Worktree {
            detail: "crate manifest is not two levels under the git worktree".to_owned(),
        });
    }
    if !manifest_dir.join("Cargo.toml").is_file() {
        return Err(SourceLoadError::Worktree {
            detail: "git worktree does not contain the crate manifest".to_owned(),
        });
    }
    Ok(root)
}

fn ensure_baseline_exists(root: &Path, baseline: &str) -> Result<(), SourceLoadError> {
    let spec = format!("{baseline}^{{commit}}");
    let command = format!("rev-parse --verify {spec}");
    let output = git_output(root, &["rev-parse", "--verify", spec.as_str()])?;
    let stderr = match decode_utf8(output.stderr, "git rev-parse --verify stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::MissingBaseline {
                revision: baseline.to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    let stdout = decode_utf8(output.stdout, "git rev-parse --verify stdout").map_err(|detail| {
        SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail,
        }
    })?;
    if stdout.trim().is_empty() {
        return Err(SourceLoadError::MissingBaseline {
            revision: baseline.to_owned(),
            detail: format!("{command} returned an empty revision; stderr: {stderr}"),
        });
    }
    Ok(())
}

fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn rust_blob_path(record: &[u8]) -> Result<Option<String>, SourceLoadError> {
    let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
        return Err(SourceLoadError::Read {
            path: "crates".to_owned(),
            detail: format!("git ls-tree record has no path separator: {record:?}"),
        });
    };
    let header = decode_utf8(record[..tab].to_vec(), "git ls-tree header").map_err(|detail| {
        SourceLoadError::Read {
            path: "crates".to_owned(),
            detail,
        }
    })?;
    let path = decode_utf8(record[tab + 1..].to_vec(), "git ls-tree path").map_err(|detail| {
        SourceLoadError::Read {
            path: "crates".to_owned(),
            detail,
        }
    })?;
    if !is_safe_relative_path(&path) {
        return Err(SourceLoadError::Read {
            path,
            detail: "git ls-tree path is not a safe relative path".to_owned(),
        });
    }
    let mut fields = header.split(' ');
    let kind = fields.nth(1).unwrap_or_default();
    if kind == "blob" && path.starts_with("crates/") && path.ends_with(".rs") {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

fn parse_ls_tree_z(bytes: &[u8]) -> Result<Vec<String>, SourceLoadError> {
    let mut paths = Vec::new();
    for record in bytes.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        if let Some(path) = rust_blob_path(record)? {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn list_baseline_rust(root: &Path, baseline: &str) -> Result<Vec<String>, SourceLoadError> {
    let command = format!("ls-tree -r -z {baseline} -- crates");
    let output = git_output(root, &["ls-tree", "-r", "-z", baseline, "--", "crates"])?;
    let stderr = match decode_utf8(output.stderr, "git ls-tree stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::Read {
                path: "crates".to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::Read {
            path: "crates".to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    let paths = parse_ls_tree_z(&output.stdout)?;
    if paths.is_empty() {
        let detail = if stderr.trim().is_empty() {
            "git ls-tree returned an empty Rust source set under crates".to_owned()
        } else {
            format!("git ls-tree returned an empty Rust source set under crates; stderr: {stderr}")
        };
        return Err(SourceLoadError::EmptySourceSet {
            revision: baseline.to_owned(),
            detail,
        });
    }
    Ok(paths)
}

fn baseline_file_text(
    root: &Path,
    baseline: &str,
    relative_path: &str,
) -> Result<String, SourceLoadError> {
    let spec = format!("{baseline}:{relative_path}");
    let command = format!("show {spec}");
    let output = git_output(root, &["show", spec.as_str()])?;
    let stderr = match decode_utf8(output.stderr, "git show stderr") {
        Ok(text) => text,
        Err(detail) => {
            return Err(SourceLoadError::Read {
                path: relative_path.to_owned(),
                detail,
            });
        }
    };
    if !output.status.success() {
        return Err(SourceLoadError::Read {
            path: relative_path.to_owned(),
            detail: git_failure(&command, output.status.code(), &stderr),
        });
    }
    decode_utf8(output.stdout, "baseline blob").map_err(|detail| SourceLoadError::Read {
        path: relative_path.to_owned(),
        detail,
    })
}

fn candidate_source(root: &Path, relative_path: &str) -> Result<CandidateSource, SourceLoadError> {
    match std::fs::read(root.join(relative_path)) {
        Ok(bytes) => decode_utf8(bytes, "candidate")
            .map(CandidateSource::Text)
            .map_err(|detail| SourceLoadError::Read {
                path: relative_path.to_owned(),
                detail,
            }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(CandidateSource::Missing),
        Err(err) => Err(SourceLoadError::Read {
            path: relative_path.to_owned(),
            detail: format!("candidate read failed: {err}"),
        }),
    }
}

fn load_crate_sources(root: &Path, baseline: &str) -> Result<Vec<CrateSource>, SourceLoadError> {
    confirm_worktree(root)?;
    ensure_baseline_exists(root, baseline)?;
    let paths = list_baseline_rust(root, baseline)?;
    let mut sources = Vec::with_capacity(paths.len());
    for relative_path in paths {
        let baseline_text = baseline_file_text(root, baseline, &relative_path)?;
        let candidate = candidate_source(root, &relative_path)?;
        sources.push(CrateSource {
            relative_path,
            baseline_text,
            candidate,
        });
    }
    Ok(sources)
}

fn load_f_chd12_sources() -> Result<Vec<CrateSource>, SourceLoadError> {
    let root = repository_root()?;
    load_crate_sources(&root, F_CHD12_BASELINE_REVISION)
}

fn run_fixture_git(root: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .arg("-c")
        .arg("user.name=Fchd12 Fixture")
        .arg("-c")
        .arg("user.email=fchd12@example.com")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .arg("-c")
        .arg("core.autocrlf=false")
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("fixture-gitconfig-unused"))
        .env("GIT_AUTHOR_NAME", "Fchd12 Fixture")
        .env("GIT_AUTHOR_EMAIL", "fchd12@example.com")
        .env("GIT_COMMITTER_NAME", "Fchd12 Fixture")
        .env("GIT_COMMITTER_EMAIL", "fchd12@example.com")
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn git {args:?}: {err}"));
    assert!(
        output.status.success(),
        "git {args:?} exited {:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn run_readonly_git(root: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("failed to spawn git {args:?}: {err}"));
    assert!(
        output.status.success(),
        "git {args:?} exited {:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn git_stdout(output: Output) -> String {
    String::from_utf8(output.stdout).expect("git stdout is utf-8")
}

fn init_fixture_repo(root: &Path) {
    run_fixture_git(root, &["init", "-b", "main"]);
}

fn write_fixture_file(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    let parent = path.parent().expect("fixture path has a parent");
    std::fs::create_dir_all(parent).expect("create fixture directory");
    std::fs::write(path, text).expect("write fixture file");
}

fn commit_all(root: &Path, message: &str) {
    run_fixture_git(root, &["add", "-A"]);
    run_fixture_git(root, &["commit", "-m", message]);
}

fn head_sha(root: &Path) -> String {
    git_stdout(run_fixture_git(root, &["rev-parse", "HEAD"]))
        .trim()
        .to_owned()
}

fn source_named<'a>(sources: &'a [CrateSource], path: &str) -> &'a CrateSource {
    sources
        .iter()
        .find(|source| source.relative_path == path)
        .unwrap_or_else(|| panic!("missing source {path}"))
}

fn manifest_repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives two levels under the repository root")
        .to_path_buf()
}

fn assert_missing_baseline_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");

    let direct = Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "e5a90d9^{commit}"])
        .output()
        .expect("spawn git");
    assert!(!direct.status.success(), "fixture must not contain e5a90d9");
    let stderr = String::from_utf8(direct.stderr).expect("git stderr is utf-8");
    assert!(
        !stderr.trim().is_empty(),
        "git stderr was empty: {stderr:?}"
    );

    let err = load_crate_sources(root, F_CHD12_BASELINE_REVISION)
        .expect_err("missing baseline must fail");
    match err {
        SourceLoadError::MissingBaseline { revision, detail } => {
            assert_eq!(revision, F_CHD12_BASELINE_REVISION);
            assert!(
                detail.contains(stderr.trim()),
                "stderr swallowed: detail={detail}; stderr={stderr}"
            );
        }
        other => panic!("missing baseline returned {other}"),
    }
}

fn assert_empty_source_set_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, "README.md", "no rust\n");
    write_fixture_file(root, "top.rs", "fn top() {}\n");
    write_fixture_file(root, "crates/demo/README.md", "still no rust\n");
    commit_all(root, "no rust sources");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("empty source set must fail");
    match err {
        SourceLoadError::EmptySourceSet {
            revision: got,
            detail,
        } => {
            assert_eq!(got, revision);
            assert!(detail.contains("empty"), "{detail}");
        }
        other => panic!("empty source set returned {other}"),
    }

    let empty = tempfile::tempdir().expect("tempdir");
    let empty_root = empty.path();
    init_fixture_repo(empty_root);
    run_fixture_git(empty_root, &["commit", "--allow-empty", "-m", "empty"]);
    let empty_revision = head_sha(empty_root);
    let err = load_crate_sources(empty_root, &empty_revision).expect_err("empty tree must fail");
    let message = err.to_string();
    assert!(
        matches!(err, SourceLoadError::EmptySourceSet { .. }),
        "{message}"
    );
}

fn assert_non_utf8_baseline_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    let path = root.join("crates/bad/src/lib.rs");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, [0xFF, 0xFE, b'f', b'n']).expect("write invalid utf-8");
    commit_all(root, "invalid baseline utf-8");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 baseline must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert!(path.contains("lib.rs"), "{path}: {detail}");
            assert!(detail.contains("utf-8"), "{detail}");
            assert!(!detail.trim().is_empty());
        }
        other => panic!("non-utf8 baseline returned {other}"),
    }
}

fn assert_non_utf8_candidate_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    std::fs::write(root.join(LEGACY_PATH), [0xFF, 0xFE]).expect("overwrite candidate");

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 candidate must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert_eq!(path, LEGACY_PATH);
            assert!(detail.contains("utf-8"), "{detail}");
            assert_ne!(detail, "");
        }
        other => panic!("non-utf8 candidate returned {other}"),
    }
}

fn assert_candidate_directory_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    let path = root.join(LEGACY_PATH);
    std::fs::remove_file(&path).expect("remove file");
    std::fs::create_dir(&path).expect("replace file with directory");

    let err = load_crate_sources(root, &revision).expect_err("unreadable candidate must fail");
    match err {
        SourceLoadError::Read { path, detail } => {
            assert_eq!(path, LEGACY_PATH);
            assert!(
                !detail.trim().is_empty(),
                "read error dropped the failure detail"
            );
        }
        other => panic!("directory candidate returned {other}"),
    }
}

fn assert_missing_blob_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    commit_all(root, "baseline");
    let revision = head_sha(root);
    let blob = git_stdout(run_fixture_git(
        root,
        &["rev-parse", &format!("HEAD:{LEGACY_PATH}")],
    ));
    let blob = blob.trim();
    assert_eq!(blob.len(), 40, "{blob}");
    let object = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    std::fs::remove_file(object).expect("remove loose blob");

    let spec = format!("{revision}:{LEGACY_PATH}");
    let direct = Command::new("git")
        .arg("--no-pager")
        .arg("-C")
        .arg(root)
        .args(["show", spec.as_str()])
        .output()
        .expect("spawn git");
    assert!(
        !direct.status.success(),
        "deleted blob must not be readable"
    );
    let stderr = String::from_utf8(direct.stderr).expect("git stderr is utf-8");
    assert!(!stderr.trim().is_empty(), "git show stderr was empty");

    let err = load_crate_sources(root, &revision).expect_err("git show failure must fail");
    match err {
        SourceLoadError::Read { detail, .. } => {
            assert!(
                detail.contains(stderr.trim()),
                "stderr swallowed: detail={detail}; stderr={stderr}"
            );
            assert!(
                detail.contains(&format!("{:?}", direct.status.code())),
                "exit status dropped: {detail}"
            );
        }
        other => panic!("git show failure returned {other}"),
    }
}

fn assert_non_repository_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = load_crate_sources(dir.path(), F_CHD12_BASELINE_REVISION)
        .expect_err("directory that is not a worktree must fail");
    let message = err.to_string();
    assert!(
        matches!(
            err,
            SourceLoadError::Worktree { .. } | SourceLoadError::Read { .. }
        ),
        "{message}"
    );
    assert!(!message.trim().is_empty(), "{message}");
}

fn assert_read_errors_fail() {
    assert_non_utf8_baseline_fails();
    assert_non_utf8_candidate_fails();
    assert_candidate_directory_fails();
    assert_missing_blob_fails();
    assert_non_repository_fails();
    assert_non_utf8_ls_tree_path_fails();
}

#[cfg(unix)]
fn assert_non_utf8_ls_tree_path_fails() {
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    let mut bytes = root.join("crates").into_os_string().into_vec();
    bytes.extend_from_slice(b"/\xff.rs");
    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, b"fn bad_path() {}\n").expect("write");
    commit_all(root, "non utf-8 path");
    let revision = head_sha(root);

    let err = load_crate_sources(root, &revision).expect_err("non-utf8 path must fail");
    let message = err.to_string();
    assert!(message.contains("utf-8"), "{message}");
    assert!(matches!(err, SourceLoadError::Read { .. }), "{message}");
}

#[cfg(not(unix))]
fn assert_non_utf8_ls_tree_path_fails() {}

fn assert_disk_candidate_beats_head_then_restores() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    init_fixture_repo(root);
    write_fixture_file(root, LEGACY_PATH, LEGACY_BASELINE);
    write_fixture_file(root, GONE_PATH, GONE_BASELINE);
    commit_all(root, "baseline");
    let baseline = head_sha(root);

    std::fs::remove_file(root.join(GONE_PATH)).expect("delete baseline file");
    write_fixture_file(root, LEGACY_PATH, LEGACY_HEAD);
    commit_all(root, "mechanical field");
    let head = head_sha(root);
    assert_ne!(baseline, head);

    write_fixture_file(root, LEGACY_PATH, LEGACY_STAGED);
    run_fixture_git(root, &["add", "--", LEGACY_PATH]);
    write_fixture_file(root, LEGACY_PATH, LEGACY_DISK);

    let loaded = load_crate_sources(root, &baseline).expect("load dirty worktree");
    assert_eq!(loaded.len(), 2, "{loaded:?}");
    let legacy = source_named(&loaded, LEGACY_PATH);
    assert_eq!(legacy.baseline_text, LEGACY_BASELINE);
    assert_eq!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_DISK.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_HEAD.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_STAGED.to_owned())
    );
    assert_ne!(legacy.candidate, CandidateSource::Text(String::new()));
    let gone = source_named(&loaded, GONE_PATH);
    assert_eq!(gone.baseline_text, GONE_BASELINE);
    assert_eq!(gone.candidate, CandidateSource::Missing);
    assert_ne!(gone.candidate, CandidateSource::Text(String::new()));

    write_fixture_file(root, LEGACY_PATH, LEGACY_HEAD);
    let restored = load_crate_sources(root, &baseline).expect("load restored worktree");
    let legacy = source_named(&restored, LEGACY_PATH);
    assert_eq!(legacy.baseline_text, LEGACY_BASELINE);
    assert_eq!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_HEAD.to_owned())
    );
    assert_ne!(
        legacy.candidate,
        CandidateSource::Text(LEGACY_STAGED.to_owned())
    );
    assert_eq!(
        source_named(&restored, GONE_PATH).candidate,
        CandidateSource::Missing
    );
}

fn assert_formal_worktree_baseline_loads() {
    let root = manifest_repository_root();
    let sources = load_f_chd12_sources().expect("formal baseline e5a90d9 must load");
    assert!(
        !sources.is_empty(),
        "formal scan must not succeed with an empty set"
    );

    let listed = git_stdout(run_readonly_git(
        &root,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            F_CHD12_BASELINE_REVISION,
            "--",
            "crates",
        ],
    ));
    let expected: Vec<&str> = listed
        .split('\0')
        .filter(|path| path.ends_with(".rs"))
        .collect();
    let actual: Vec<&str> = sources
        .iter()
        .map(|source| source.relative_path.as_str())
        .collect();
    assert_eq!(actual, expected);

    let sample_path = "crates/thala-daemon/src/cli.rs";
    let sample = source_named(&sources, sample_path);
    let baseline_blob = git_stdout(run_readonly_git(
        &root,
        &[
            "show",
            &format!("{F_CHD12_BASELINE_REVISION}:{sample_path}"),
        ],
    ));
    let head_blob = git_stdout(run_readonly_git(
        &root,
        &["show", &format!("HEAD:{sample_path}")],
    ));
    assert_eq!(sample.baseline_text, baseline_blob);
    assert_ne!(sample.baseline_text, head_blob);
    let disk = std::fs::read_to_string(root.join(sample_path)).expect("read disk candidate");
    assert_eq!(sample.candidate, CandidateSource::Text(disk));
    assert!(
        lex(&sample.baseline_text).is_ok(),
        "baseline text must stay parseable"
    );
}

#[test]
fn m5_chd12_source_loader_reads_worktree_and_rejects_missing_baseline() {
    assert_missing_baseline_fails();
    assert_empty_source_set_fails();
    assert_read_errors_fail();
    assert_disk_candidate_beats_head_then_restores();
    assert_formal_worktree_baseline_loads();
}
