//! naming lint（規格 §3 第 5 點）。
//!
//! - Rust：掃 `crates/*/src/**/*.rs`（排除 `thala-domain/src/naming.rs`）的 `pub struct|pub enum|pub trait` 名稱，
//!   名稱必須在 `UNIFIED_NAMES` 的 Rust 識別字欄、`EXACT_WHITELIST`，或以 `SUFFIX_WHITELIST` 結尾；
//!   黑名單名稱或 CamelCase 組成詞命中黑名單者一律失敗。
//! - Markdown：掃 `docs/m1-spec.md`、`CLAUDE.md`、`README.md` 的非 code-fence 行，跳過表格列、
//!   含「黑名單／禁止／禁用／不得」的行，以及前一行為 `<!-- naming-lint: allow -->` 的行。
//!   讀檔先把 `\r\n` 正規化為 `\n`。

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use thala_domain::naming::{BLACKLIST, EXACT_WHITELIST, SUFFIX_WHITELIST, UNIFIED_NAMES};
use walkdir::WalkDir;

const SKIP_KEYWORDS: &[&str] = &["黑名單", "禁止", "禁用", "不得"];
const ALLOW_MARKER: &str = "<!-- naming-lint: allow -->";
const MARKDOWN_FILES: &[&str] = &["docs/m1-spec.md", "CLAUDE.md", "README.md"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// 把 CamelCase 拆成組成詞，例如 `PolicyRef` → `["Policy", "Ref"]`。
fn camel_components(name: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for ch in name.chars() {
        if ch.is_ascii_uppercase() || parts.is_empty() {
            parts.push(String::new());
        }
        if let Some(last) = parts.last_mut() {
            last.push(ch);
        }
    }
    parts
}

/// 回傳 `None` 表示合法，`Some(原因)` 表示違規。
fn check_rust_name(name: &str) -> Option<String> {
    if BLACKLIST.contains(&name) {
        return Some(format!("黑名單名稱 `{name}`"));
    }
    if camel_components(name)
        .iter()
        .any(|part| BLACKLIST.contains(&part.as_str()))
    {
        return Some(format!("名稱含黑名單組成詞 `{name}`"));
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

fn pub_type_regex() -> Regex {
    Regex::new(r"\bpub\s+(?:struct|enum|trait)\s+([A-Za-z_][A-Za-z0-9_]*)").expect("valid regex")
}

/// 掃單一 Rust 來源文字，回傳違規訊息（含行號）。
fn scan_rust_source(label: &str, text: &str) -> Vec<String> {
    let re = pub_type_regex();
    let text = normalize(text);
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        for cap in re.captures_iter(line) {
            let name = &cap[1];
            if let Some(reason) = check_rust_name(name) {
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

fn rust_sources() -> Vec<(String, String)> {
    let crates_dir = repo_root().join("crates");
    let skip_suffix = Path::new("thala-domain").join("src").join("naming.rs");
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
        if path.ends_with(&skip_suffix) {
            continue;
        }
        let text = fs::read_to_string(path).expect("read rust source");
        out.push((rel.display().to_string(), text));
    }
    out.sort();
    out
}

// ---- 規則單元測試（以字串直接驗證掃描器本身）----

#[test]
fn rust_accepts_unified_and_suffixed_names() {
    let src = "pub struct Claim;\npub struct ClaimId(u64);\npub enum DecisionKind { A }\npub trait JudgmentPort {}\npub struct Seq(pub u64);\n";
    assert!(scan_rust_source("t.rs", src).is_empty());
}

#[test]
fn rust_rejects_blacklisted_and_unknown_names() {
    let src = "pub struct WorkSpec;\npub struct PolicyRef;\npub struct Frobnicator;\n";
    let v = scan_rust_source("t.rs", src);
    assert_eq!(v.len(), 3, "got {v:?}");
    assert!(v[0].contains("t.rs:1"));
    assert!(v[1].contains("組成詞"));
    assert!(v[2].contains("白名單"));
}

#[test]
fn rust_ignores_non_pub_items() {
    assert!(scan_rust_source("t.rs", "struct WorkSpec;\nfn Frobnicator() {}\n").is_empty());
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
        violations.extend(scan_rust_source(&label, &text));
    }
    assert!(violations.is_empty(), "naming lint (rust): {violations:#?}");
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
