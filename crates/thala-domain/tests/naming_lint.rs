//! naming lint（規格 §3 第 5 點）。
//!
//! - Rust：掃 `crates/*/src/**/*.rs`（排除 `thala-domain/src/naming.rs`）的 `pub struct|pub enum|pub trait` 名稱（thala-testkit 只查黑名單），
//!   名稱必須在 `UNIFIED_NAMES` 的 Rust 識別字欄、`EXACT_WHITELIST`，或以 `SUFFIX_WHITELIST` 結尾；
//!   黑名單名稱（整名比對）一律失敗。
//! - Markdown：掃 `docs/m1-spec.md`、`docs/m2-spec.md`、`docs/m3-spec.md`、`docs/m4-spec.md`、`README.md` 的非 code-fence 行（`CLAUDE.md` 由 paulsha-conventions 管理、不掃），跳過表格列、
//!   含「黑名單／禁止／禁用／不得」的行，以及前一行為 `<!-- naming-lint: allow -->` 的行。
//!   讀檔先把 `\r\n` 正規化為 `\n`。

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use thala_domain::naming::{BLACKLIST, EXACT_WHITELIST, SUFFIX_WHITELIST, UNIFIED_NAMES};
use walkdir::WalkDir;

const SKIP_KEYWORDS: &[&str] = &["黑名單", "禁止", "禁用", "不得"];
const ALLOW_MARKER: &str = "<!-- naming-lint: allow -->";
const MARKDOWN_FILES: &[&str] = &[
    "docs/m1-spec.md",
    "docs/m2-spec.md",
    "docs/m3-spec.md",
    "docs/m4-spec.md",
    "docs/m5-spec.md",
    "README.md",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 回傳 `None` 表示合法，`Some(原因)` 表示違規。
fn check_rust_name(name: &str) -> Option<String> {
    if BLACKLIST.contains(&name) {
        return Some(format!("黑名單名稱 `{name}`"));
    }
    if UNIFIED_NAMES.iter().any(|(_, rust, _)| *rust == name) {
        return None;
    }
    if EXACT_WHITELIST.contains(&name) {
        return None;
    }
    if SUFFIX_WHITELIST
        .iter()
        .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
    {
        return None;
    }
    Some(format!("不在統一名稱或後綴白名單 `{name}`"))
}

fn check_blacklist_only(name: &str) -> Option<String> {
    if BLACKLIST.contains(&name) {
        return Some(format!("黑名單名稱 `{name}`"));
    }
    None
}

fn pub_type_regex() -> Regex {
    Regex::new(r"\bpub\s+(?:struct|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)").expect("valid regex")
}

/// 掃單一 Rust 來源文字，回傳違規訊息（含行號）。
fn scan_rust_source(label: &str, text: &str) -> Vec<String> {
    scan_rust_source_mode(label, text, true)
}

/// `require_whitelist=false` 時只查黑名單：thala-testkit 是測試基礎設施（SimGit、JudgmentStub、
/// CounterSeq、ClaimFactsBuilder…），型別名不受統一名稱白名單約束，但仍不得使用黑名單名稱（規格 §3 第 5 點）。
fn scan_rust_source_mode(label: &str, text: &str, require_whitelist: bool) -> Vec<String> {
    let re = pub_type_regex();
    let text = normalize(text);
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        for cap in re.captures_iter(line) {
            let name = &cap[1];
            let verdict = if require_whitelist {
                check_rust_name(name)
            } else {
                check_blacklist_only(name)
            };
            if let Some(reason) = verdict {
                out.push(format!("{label}:{}: {reason}", idx + 1));
            }
        }
    }
    out
}

/// 黑名單詞的 ASCII 詞邊界比對（不把 CJK 字元當成單詞字元）。
fn blacklist_regexes() -> Vec<(&'static str, Regex)> {
    BLACKLIST
        .iter()
        .map(|term| {
            let re = Regex::new(&format!(r"(?-u:\b){}(?-u:\b)", regex::escape(term)))
                .expect("valid regex");
            (*term, re)
        })
        .collect()
}

/// 掃單一 Markdown 文字，回傳違規訊息（含行號）。
fn scan_markdown(label: &str, text: &str) -> Vec<String> {
    let text = normalize(text);
    let terms = blacklist_regexes();
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut prev_trimmed = "";
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            prev_trimmed = trimmed;
            continue;
        }
        let skip = in_fence
            || line.trim_start().starts_with('|')
            || SKIP_KEYWORDS.iter().any(|k| line.contains(k))
            || prev_trimmed == ALLOW_MARKER;
        if !skip {
            for (term, re) in &terms {
                if re.is_match(line) {
                    out.push(format!("{label}:{}: 黑名單詞 `{term}`", idx + 1));
                }
            }
        }
        prev_trimmed = trimmed;
    }
    out
}

fn crate_sources() -> Vec<(String, String)> {
    let crates_dir = repo_root().join("crates");
    let mut out = Vec::new();
    for entry in WalkDir::new(&crates_dir).into_iter().filter_map(Result::ok) {
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&crates_dir) else {
            continue;
        };
        if rel.components().nth(1).and_then(|c| c.as_os_str().to_str()) != Some("src") {
            continue;
        }
        let text = fs::read_to_string(path).expect("read rust source");
        // 標籤一律用 `/` 分隔：Windows 的 `\` 會讓 `starts_with("thala-testkit/")` 判錯模式。
        let label = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out.push((label, text));
    }
    out.sort();
    out
}

fn rust_sources() -> Vec<(String, String)> {
    let skip_suffix = Path::new("thala-domain").join("src").join("naming.rs");
    crate_sources()
        .into_iter()
        .filter(|(rel, _)| !Path::new(rel).ends_with(&skip_suffix))
        .collect()
}

fn declaration_macros(source: &str) -> Vec<String> {
    let declaration = Regex::new(r"\bpub(?:\s*\([^)]*\))?\s+(?:struct|enum|trait)\b|\$vis")
        .expect("valid declaration pattern");
    let macro_start = Regex::new(r"macro_rules!\s*([A-Za-z_][A-Za-z0-9_]*)\s*([\{\(\[])")
        .expect("valid macro pattern");
    let mut violations = Vec::new();
    for found in macro_start.captures_iter(source) {
        let whole = found.get(0).expect("whole macro match");
        let name = found.get(1).expect("macro name").as_str();
        let open_index = whole.end() - 1;
        let Some(end) = matching_group_end(source, open_index) else {
            violations.push(name.to_owned());
            continue;
        };
        if declaration.is_match(&mask_comments_and_literals(&source[whole.end()..end])) {
            violations.push(name.to_owned());
        }
    }
    violations
}

fn matching_group_end(source: &str, open_index: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let opener = *bytes.get(open_index)?;
    let mut stack = vec![opener];
    let mut cursor = open_index + 1;
    while cursor < bytes.len() {
        if let Some(end) = skip_comment_or_literal(source, cursor) {
            cursor = end;
            continue;
        }
        match bytes[cursor] {
            b'{' | b'(' | b'[' => stack.push(bytes[cursor]),
            b'}' | b')' | b']' => {
                let expected = match bytes[cursor] {
                    b'}' => b'{',
                    b')' => b'(',
                    b']' => b'[',
                    _ => unreachable!(),
                };
                if stack.pop() != Some(expected) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(cursor);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn mask_comments_and_literals(source: &str) -> String {
    let mut bytes = source.as_bytes().to_vec();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if let Some(end) = skip_comment_or_literal(source, cursor) {
            for byte in &mut bytes[cursor..end] {
                if *byte != b'\n' && *byte != b'\r' {
                    *byte = b' ';
                }
            }
            cursor = end;
        } else {
            cursor += 1;
        }
    }
    String::from_utf8(bytes).expect("masking preserves valid UTF-8")
}

fn skip_comment_or_literal(source: &str, cursor: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(cursor..cursor + 2) == Some(b"//") {
        return Some(
            bytes[cursor..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| cursor + offset),
        );
    }
    if bytes.get(cursor..cursor + 2) == Some(b"/*") {
        let mut depth = 1usize;
        let mut index = cursor + 2;
        while index + 1 < bytes.len() {
            match &bytes[index..index + 2] {
                b"/*" => {
                    depth += 1;
                    index += 2;
                }
                b"*/" => {
                    depth -= 1;
                    index += 2;
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => index += 1,
            }
        }
        return Some(bytes.len());
    }
    if let Some(end) = raw_string_end(bytes, cursor) {
        return Some(end);
    }
    match bytes.get(cursor).copied()? {
        b'"' => quoted_end(bytes, cursor, b'"'),
        b'\'' => char_literal_end(source, cursor),
        _ => None,
    }
}

fn raw_string_end(bytes: &[u8], cursor: usize) -> Option<usize> {
    let raw_start = match bytes.get(cursor..cursor + 2) {
        Some(b"br") | Some(b"cr") => cursor + 1,
        _ if bytes.get(cursor) == Some(&b'r') => cursor,
        _ => return None,
    };
    let mut quote = raw_start + 1;
    while bytes.get(quote) == Some(&b'#') {
        quote += 1;
    }
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let hash_count = quote - raw_start - 1;
    let mut index = quote + 1;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            let suffix_end = index + 1 + hash_count;
            if suffix_end <= bytes.len()
                && bytes[index + 1..suffix_end]
                    .iter()
                    .all(|byte| *byte == b'#')
            {
                return Some(suffix_end);
            }
        }
        index += 1;
    }
    Some(bytes.len())
}

fn quoted_end(bytes: &[u8], quote: usize, delimiter: u8) -> Option<usize> {
    let mut cursor = quote + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => cursor += 2,
            byte if byte == delimiter => return Some(cursor + 1),
            b'\n' if delimiter == b'"' => return None,
            _ => cursor += 1,
        }
    }
    None
}

fn char_literal_end(source: &str, quote: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = quote + 1;
    if bytes.get(cursor) == Some(&b'\\') {
        cursor += 1;
        match bytes.get(cursor).copied()? {
            b'u' if bytes.get(cursor + 1) == Some(&b'{') => {
                cursor += 2;
                while bytes.get(cursor).is_some_and(|byte| *byte != b'}') {
                    cursor += 1;
                }
                cursor += 1;
            }
            b'x' => cursor += 3,
            _ => cursor += 1,
        }
    } else {
        let character = source.get(cursor..)?.chars().next()?;
        cursor += character.len_utf8();
    }
    (bytes.get(cursor) == Some(&b'\'')).then_some(cursor + 1)
}

// ---- 規則單元測試（以字串直接驗證掃描器本身）----

#[test]
fn rust_accepts_unified_and_suffixed_names() {
    let src = "pub struct Claim;\npub struct ClaimId(u64);\npub enum DecisionKind { A }\npub trait JudgmentPort {}\npub struct Seq(pub u64);\n";
    assert!(scan_rust_source("t.rs", src).is_empty());
}

#[test]
fn rust_rejects_blacklisted_and_unknown_names() {
    let src = "pub struct WorkSpec;\npub struct Frobnicator;\n";
    let v = scan_rust_source("t.rs", src);
    assert_eq!(v.len(), 2, "got {v:?}");
    assert!(v[0].contains("t.rs:1"));
    assert!(v[0].contains("黑名單"));
    assert!(v[1].contains("白名單"));
}

#[test]
fn rust_checks_whole_name_not_camel_components() {
    // 規格 §3 只要求「名稱必在統一名稱或後綴白名單」；不拆組成詞比對黑名單（YAGNI）。
    let src = "pub struct PolicyRef;\npub struct PhaseKind;\n";
    assert!(scan_rust_source("t.rs", src).is_empty());
}

#[test]
fn rust_ignores_non_pub_items() {
    assert!(scan_rust_source("t.rs", "struct WorkSpec;\nfn Frobnicator() {}\n").is_empty());
}

#[test]
fn declaration_macro_scanner_rejects_public_and_visibility_type_declarations() {
    let source = r#"
        macro_rules! public_struct { ($name:ident) => { pub struct $name; } }
        macro_rules! restricted_enum ( ($name:ident) => { pub(crate) enum $name {} } );
        macro_rules! forwarded_trait [ ($vis:vis $name:ident) => { $vis trait $name {} } ];
        macro_rules! quoted_delimiters { () => { const TEXT: &str = "}}])"; pub struct Hidden; }; }
    "#;
    let violations = declaration_macros(source);
    assert_eq!(
        violations,
        vec![
            "public_struct",
            "restricted_enum",
            "forwarded_trait",
            "quoted_delimiters"
        ]
    );
}

#[test]
fn declaration_macro_scanner_allows_harmless_macros_with_each_delimiter() {
    let source = r#"
        macro_rules! add_one { ($value:expr) => { $value + 1 }; }
        macro_rules! add_two ( ($value:expr) => { $value + 2 }; );
        macro_rules! add_three [ ($value:expr) => { $value + 3 }; ];
        macro_rules! literal_and_comment { () => { /* } pub struct Hidden */ const TEXT: &str = "pub struct AlsoHidden }"; }; }
    "#;
    assert!(declaration_macros(source).is_empty());
}

#[test]
fn markdown_flags_blacklist_in_prose() {
    let v = scan_markdown("t.md", "工作包使用 WorkSpec 會失敗\n");
    assert_eq!(v.len(), 1, "got {v:?}");
    assert!(v[0].contains("WorkSpec"));
}

#[test]
fn markdown_flags_blacklist_adjacent_to_cjk() {
    let v = scan_markdown("t.md", "沒有autosync 次數參數\n");
    assert_eq!(v.len(), 1, "got {v:?}");
}

#[test]
fn markdown_skips_tables_fences_keywords_and_allow_marker() {
    let text = "| 表 | WorkSpec |\n```\nWorkSpec\n```\n禁止使用 WorkSpec\n不得 WorkSpec\n黑名單：WorkSpec\n<!-- naming-lint: allow -->\nWorkSpec 例句\n";
    assert!(scan_markdown("t.md", text).is_empty());
}

#[test]
fn markdown_normalizes_crlf() {
    let v = scan_markdown("t.md", "第一行\r\n說明 Proposal 內容\r\n");
    assert_eq!(v.len(), 1, "got {v:?}");
    assert!(v[0].contains(":2:"));
}

// ---- 對真實 repo 的掃描 ----

#[test]
fn rust_sources_pass_naming_lint() {
    let mut violations = Vec::new();
    for (label, text) in rust_sources() {
        let require_whitelist = !label.starts_with("thala-testkit/");
        violations.extend(scan_rust_source_mode(&label, &text, require_whitelist));
    }
    assert!(violations.is_empty(), "naming lint (rust): {violations:#?}");

    // testkit 仍受黑名單約束：造一個黑名單名稱確認 blacklist-only 模式會抓到
    let bad = scan_rust_source_mode("thala-testkit/src/x.rs", "pub struct WorkSpec;", false);
    assert_eq!(bad.len(), 1, "testkit 黑名單名稱必須被攔下");
    let ok = scan_rust_source_mode("thala-testkit/src/x.rs", "pub struct SimGit;", false);
    assert!(ok.is_empty(), "testkit 非黑名單名稱不受白名單約束");
}

#[test]
fn no_declaration_macros() {
    let violations: Vec<_> = crate_sources()
        .into_iter()
        .flat_map(|(label, text)| {
            declaration_macros(&text)
                .into_iter()
                .map(move |name| format!("{label}: macro_rules! {name}"))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "declaration macros found: {violations:#?}"
    );
}

#[test]
fn markdown_docs_pass_naming_lint() {
    let mut violations = Vec::new();
    for rel in MARKDOWN_FILES {
        let text = fs::read_to_string(repo_root().join(rel)).expect("read markdown doc");
        violations.extend(scan_markdown(rel, &text));
    }
    assert!(
        violations.is_empty(),
        "naming lint (markdown): {violations:#?}"
    );
}

/// 抽出整份規格所有 code block 內的 pub struct／enum／trait 名稱。
fn spec_type_names() -> Vec<String> {
    let re = pub_type_regex();
    let mut names = Vec::new();
    for spec in [
        "m1-spec.md",
        "m2-spec.md",
        "m3-spec.md",
        "m4-spec.md",
        "m5-spec.md",
    ] {
        let text =
            normalize(&fs::read_to_string(repo_root().join("docs").join(spec)).expect("read spec"));
        let mut in_fence = false;
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                for cap in re.captures_iter(line) {
                    names.push(cap[1].to_string());
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

#[test]
fn spec_types_are_whitelisted() {
    let names = spec_type_names();
    assert!(!names.is_empty(), "規格 code block 抽不到任何 pub 型別");
    assert_eq!(
        names, EXACT_WHITELIST,
        "白名單需等於整份規格 code block 型別集合"
    );
    let rejected: Vec<String> = names
        .iter()
        .filter_map(|name| check_rust_name(name).map(|reason| format!("{name}: {reason}")))
        .collect();
    assert!(
        rejected.is_empty(),
        "規格型別未被 naming 規則接受: {rejected:#?}"
    );
}

fn markdown_code_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut in_fence = false;
    for line in normalize(text).lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                blocks.push(std::mem::take(&mut current));
            }
            in_fence = !in_fence;
        } else if in_fence {
            current.push_str(line);
            current.push('\n');
        }
    }
    blocks
}

fn m2_spec_prose_type_tokens(text: &str) -> Vec<String> {
    let inline_code = Regex::new(r"`([^`]+)`").expect("valid inline code pattern");
    let camel_type =
        Regex::new(r"[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+").expect("valid CamelCase pattern");
    let mut tokens = Vec::new();
    let mut in_fence = false;
    for line in normalize(text).lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        for code in inline_code.captures_iter(line) {
            let code = &code[1];
            for found in camel_type.find_iter(code) {
                let start = found.start();
                if code[..start].ends_with("::") {
                    continue;
                }
                tokens.push(found.as_str().to_owned());
            }
        }
    }
    tokens.sort();
    tokens.dedup();
    tokens
}

fn declared_source_type_names() -> Vec<String> {
    let declaration = Regex::new(r"\b(?:struct|enum|trait|type)\s+([A-Za-z_][A-Za-z0-9_]*)")
        .expect("valid source type declaration pattern");
    let mut names = Vec::new();
    for (_, source) in crate_sources() {
        for cap in declaration.captures_iter(&mask_comments_and_literals(&source)) {
            names.push(cap[1].to_owned());
        }
    }
    names.sort();
    names.dedup();
    names
}

fn public_type_aliases(source: &str) -> Vec<String> {
    let alias = Regex::new(r"\bpub(?:\s*\([^)]*\))?\s+type\s+([A-Za-z_][A-Za-z0-9_]*)")
        .expect("valid public type alias pattern");
    alias
        .captures_iter(&mask_comments_and_literals(source))
        .map(|cap| cap[1].to_owned())
        .collect()
}

#[test]
fn public_type_alias_scanner_finds_public_aliases() {
    assert_eq!(
        public_type_aliases(
            "pub type ArtifactType = String; pub(crate) type Internal = u8; type Private = bool;"
        ),
        vec!["ArtifactType", "Internal"]
    );
}

#[test]
fn m2_spec_prose_types_are_declared() {
    const COMMON_TYPES: &[&str] = &[
        "BTreeMap",
        "BTreeSet",
        "Option",
        "Vec",
        "String",
        "PathBuf",
        "TempDir",
        "Result",
        "Box",
        "Some",
        "None",
        "Ok",
        "Err",
        "Command",
        "Connection",
    ];
    let docs_dir = repo_root().join("docs");
    let m1 = fs::read_to_string(docs_dir.join("m1-spec.md")).expect("read M1 spec");
    let m2 = fs::read_to_string(docs_dir.join("m2-spec.md")).expect("read M2 spec");
    let code = [markdown_code_blocks(&m1), markdown_code_blocks(&m2)]
        .concat()
        .join("\n");
    let source_names = declared_source_type_names();
    let violations: Vec<_> = m2_spec_prose_type_tokens(&m2)
        .into_iter()
        .filter(|name| !COMMON_TYPES.contains(&name.as_str()))
        .filter(|name| {
            !code.contains(name.as_str())
                && check_rust_name(name).is_some()
                && !source_names.contains(name)
        })
        .collect();
    assert!(
        violations.is_empty(),
        "M2 規格散文引用未宣告型別名稱: {violations:#?}"
    );
}

#[test]
fn m3_spec_prose_types_are_declared() {
    const COMMON_TYPES: &[&str] = &[
        "BTreeMap",
        "BTreeSet",
        "Option",
        "Vec",
        "String",
        "PathBuf",
        "TempDir",
        "Result",
        "Box",
        "Some",
        "None",
        "Ok",
        "Err",
        "Command",
        "Connection",
        "RelativePaths",
    ];
    let docs_dir = repo_root().join("docs");
    let specs = ["m1-spec.md", "m2-spec.md", "m3-spec.md"]
        .map(|name| fs::read_to_string(docs_dir.join(name)).expect("read spec"));
    let code = specs
        .iter()
        .flat_map(|spec| markdown_code_blocks(spec))
        .collect::<Vec<_>>()
        .join("\n");
    let source_names = declared_source_type_names();
    let violations: Vec<_> = m2_spec_prose_type_tokens(&specs[2])
        .into_iter()
        .filter(|name| !COMMON_TYPES.contains(&name.as_str()))
        .filter(|name| {
            !code.contains(name.as_str())
                && check_rust_name(name).is_some()
                && !source_names.contains(name)
        })
        .collect();
    assert!(
        violations.is_empty(),
        "M3 規格散文引用未宣告型別名稱: {violations:#?}"
    );
}

#[test]
fn no_pub_type_alias_for_new_types() {
    const ALLOWED_M1_ALIASES: &[&str] = &[
        "ArtifactType",
        "ProducerName",
        "UnknownReason",
        "RequestedAction",
    ];
    let allowed: std::collections::HashSet<_> = ALLOWED_M1_ALIASES.iter().copied().collect();
    let violations: Vec<_> = crate_sources()
        .into_iter()
        .filter(|(label, _)| {
            [
                "thala-domain/src/",
                "thala-store/src/",
                "thala-git/src/",
                "thala-daemon/src/",
            ]
            .iter()
            .any(|prefix| label.starts_with(prefix))
        })
        .flat_map(|(label, source)| {
            public_type_aliases(&source)
                .into_iter()
                .filter(|name| !allowed.contains(name.as_str()))
                .map(move |name| format!("{label}: pub type {name}"))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "新增 pub type alias 不在允許清單: {violations:#?}"
    );
}

#[test]
fn domain_sources_do_not_use_platform_apis() {
    let violations: Vec<_> = crate_sources()
        .into_iter()
        .filter(|(label, _)| label.starts_with("thala-domain/src/"))
        .flat_map(|(label, source)| {
            let code = mask_comments_and_literals(&source);
            ["libc::", "windows_sys::"]
                .into_iter()
                .filter(move |needle| code.contains(needle))
                .map(move |needle| format!("{label}: {needle}"))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "純領域原始碼不得呼叫平台 API: {violations:#?}"
    );
}

/// F-NAM1（規格 §12.2）：naming lint 必須涵蓋 `docs/m5-spec.md`。
#[test]
fn naming_lint_covers_m5_spec() {
    assert!(
        MARKDOWN_FILES.contains(&"docs/m5-spec.md"),
        "MARKDOWN_FILES 必須含 docs/m5-spec.md"
    );
    let text =
        fs::read_to_string(repo_root().join("docs").join("m5-spec.md")).expect("read M5 spec");
    assert!(
        scan_markdown("docs/m5-spec.md", &text).is_empty(),
        "M5 規格散文不得含黑名單詞"
    );
    assert!(
        spec_type_names().contains(&"ChildClaimSpawnRecord".to_owned()),
        "spec_type_names 必須抽取 m5-spec 的 code block 型別"
    );
    assert_eq!(
        spec_type_names(),
        EXACT_WHITELIST,
        "EXACT_WHITELIST 必須等於抽取結果（含 m5-spec）"
    );
}
