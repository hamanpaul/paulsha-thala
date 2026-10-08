//! purity lint（規格 §2.3）：`thala-domain` 原始碼零 I/O、零時鐘、零環境、零 rusqlite／tokio／rand、零平台 cfg。
//! 掃描範圍：`crates/thala-domain/src/**/*.rs`，讀檔先把 `\r\n` 正規化為 `\n`。

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use walkdir::WalkDir;

const FORBIDDEN: &[(&str, &str)] = &[
    (r"std::fs\b", "std::fs"),
    (r"std::process\b", "std::process"),
    (r"std::time\b", "std::time"),
    (r"std::env\b", "std::env"),
    (
        r"std::\{[^}]*\b(?:fs|process|time|env)\b",
        "std::{...} 匯入禁用模組",
    ),
    (r"\brusqlite\b", "rusqlite"),
    (r"\btokio\b", "tokio"),
    (r"\brand\b", "rand"),
    (r"cfg\(\s*target_os", "cfg(target_os"),
    (r"cfg\(\s*windows", "cfg(windows"),
    (r"cfg\(\s*unix", "cfg(unix"),
];

fn domain_src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// 掃單一原始碼文字，回傳違規訊息（含行號）。
fn scan_text(label: &str, text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n");
    let patterns: Vec<(Regex, &str)> = FORBIDDEN
        .iter()
        .map(|(pat, what)| (Regex::new(pat).expect("valid regex"), *what))
        .collect();
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        for (re, what) in &patterns {
            if re.is_match(line) {
                out.push(format!("{label}:{}: 禁用 {what}", idx + 1));
            }
        }
    }
    out
}

#[test]
fn detects_io_clock_env_and_platform_usage() {
    assert_eq!(scan_text("t.rs", "use std::fs;\n").len(), 1);
    assert_eq!(
        scan_text("t.rs", "let t = std::time::Instant::now();\n").len(),
        1
    );
    assert_eq!(
        scan_text("t.rs", "use std::{collections::BTreeMap, env};\n").len(),
        1
    );
    assert_eq!(scan_text("t.rs", "use rusqlite::Connection;\n").len(), 1);
    assert_eq!(
        scan_text("t.rs", "#[cfg(target_os = \"linux\")]\n").len(),
        1
    );
    assert_eq!(scan_text("t.rs", "#[cfg(windows)]\n").len(), 1);
    assert_eq!(scan_text("t.rs", "#[cfg(unix)]\n").len(), 1);
    assert_eq!(
        scan_text("t.rs", "let x = rand::random::<u8>();\n").len(),
        1
    );
    assert_eq!(
        scan_text("t.rs", "async fn f() { tokio::spawn(g()); }\n").len(),
        1
    );
}

#[test]
fn accepts_pure_code_and_near_miss_identifiers() {
    let src = "use std::collections::BTreeMap;\nlet brand = 1;\nlet operand = 2;\nlet random_value = 3;\nlet fsync = 4;\n";
    assert!(scan_text("t.rs", src).is_empty());
}

#[test]
fn reports_line_number_with_crlf_input() {
    let v = scan_text("t.rs", "fn a() {}\r\nuse std::fs;\r\n");
    assert_eq!(v.len(), 1, "got {v:?}");
    assert!(v[0].contains(":2:"));
}

#[test]
fn thala_domain_src_is_pure() {
    let mut violations = Vec::new();
    for entry in WalkDir::new(domain_src_dir())
        .into_iter()
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = fs::read_to_string(path).expect("read domain source");
        violations.extend(scan_text(&path.display().to_string(), &text));
    }
    assert!(violations.is_empty(), "purity lint: {violations:#?}");
}
