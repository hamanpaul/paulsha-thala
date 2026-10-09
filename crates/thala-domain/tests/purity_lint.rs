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
    // 匯入可跨行、可巢狀：比對到該 use 語句結束的 `;` 為止（不能逐行比對）。
    (
        r"std::\{[^;]*\b(?:fs|process|time|env)\b",
        "std::{...} 匯入禁用模組",
    ),
    (r"\brusqlite\b", "rusqlite"),
    (r"\btokio\b", "tokio"),
    (r"\brand\b", "rand"),
    // 平台 cfg：直接形式與 not／any／all 巢狀、cfg!() 巨集形式都要抓到（同一行內）。
    (
        r"cfg!?\([^)\n]*\b(?:target_os|windows|unix)\b",
        "cfg(target_os|windows|unix)",
    ),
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
    // 整檔比對（不逐行），行號由匹配起點之前的換行數推得。
    for (re, what) in &patterns {
        for m in re.find_iter(&text) {
            let line = text[..m.start()].matches('\n').count() + 1;
            out.push(format!("{label}:{line}: 禁用 {what}"));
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
fn detects_negated_nested_and_macro_platform_cfg() {
    assert_eq!(scan_text("t.rs", "#[cfg(not(windows))]\n").len(), 1);
    assert_eq!(scan_text("t.rs", "#[cfg(any(unix, test))]\n").len(), 1);
    assert_eq!(scan_text("t.rs", "if cfg!(windows) {}\n").len(), 1);
    assert_eq!(
        scan_text("t.rs", "#[cfg(all(test, not(target_os = \"linux\")))]\n").len(),
        1
    );
}

#[test]
fn accepts_cfg_test_and_feature_gates() {
    assert!(scan_text("t.rs", "#[cfg(test)]\n#[cfg(feature = \"x\")]\n").is_empty());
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
fn detects_multiline_std_brace_import() {
    // rustfmt 會把過長的 use 拆成多行，禁用模組可能落在第二行以後。
    let v = scan_text(
        "t.rs",
        "use std::{\n    collections::BTreeMap,\n    fs,\n};\n",
    );
    assert_eq!(v.len(), 1, "got {v:?}");
    assert!(v[0].contains(":1:"), "got {v:?}");
}

#[test]
fn detects_nested_brace_std_import() {
    let v = scan_text("t.rs", "use std::{collections::{BTreeMap}, process};\n");
    assert_eq!(v.len(), 1, "got {v:?}");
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

#[test]
fn c2_no_phase_special_case() {
    let source = fs::read_to_string(domain_src_dir().join("next_step.rs"))
        .expect("read next_step derivation source");
    let violations = c2_no_phase_special_case_violations(&source);
    assert!(
        violations.is_empty(),
        "c2_no_phase_special_case: {violations:#?}"
    );
}

#[test]
fn c2_no_phase_special_case_rejects_the_legacy_m1_predicate() {
    let legacy = r#"
fn evaluate_criteria_with_diagnostics() {
    evidence.provenance.persona == Persona::Reviewer
        && matches!(criterion.verification, VerificationKind::Review { .. })
        && evidence_subject_is_resync_ancestor()
}
fn reviewer_evidence_identity() {}
let resync_count = 1;
"#;
    assert!(
        !c2_no_phase_special_case_violations(legacy).is_empty(),
        "the lint must reject the M1 persona/review/resync-specific predicate"
    );
}

fn c2_no_phase_special_case_violations(source: &str) -> Vec<String> {
    let start = source
        .find("fn evaluate_criteria_with_diagnostics(")
        .unwrap_or(0);
    let end = source[start..]
        .find("\nfn reviewer_evidence_identity(")
        .map(|offset| start + offset)
        .unwrap_or(source.len());
    let evaluator = &source[start..end];
    let mut violations = Vec::new();
    for forbidden in ["provenance.persona", "Persona::", "StageId::"] {
        if evaluator.contains(forbidden) {
            violations.push(format!("forbidden {forbidden} in criterion evaluation"));
        }
    }
    if source.contains("resync_count") || source.contains("max_sync") {
        violations.push("resync counters are forbidden".to_owned());
    }
    for (index, line) in evaluator.lines().enumerate() {
        if line.contains("VerificationKind::Review") {
            let marked = line.contains("c2-lint: contract-match")
                || index > 0
                    && evaluator
                        .lines()
                        .nth(index - 1)
                        .is_some_and(|previous| previous.contains("c2-lint: contract-match"));
            if !marked {
                violations.push(format!(
                    "Review-specific criterion contract lacks c2-lint marker at evaluator line {}: {line}",
                    index + 1
                ));
            }
        }
    }
    violations
}
