//! M6 gate 拆分防漏測試：integration 以 `--skip` 略過的慢測試，必須全部由 integration-slow 執行。
//!
//! libtest 的 `--skip` 與位置過濾都是子字串比對，所以其他測試目標中同名（或路徑包含該名稱）的
//! 測試會被 integration 略過；這裡以讀取 repo 內的兩個 gate JSON 與測試原始碼（不執行 cargo）
//! 確認那些測試所屬的目標都在 integration-slow 的 `--test` 清單內。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 一個在原始碼中找到的測試：所屬目標（`<crate>/<target>`；src 內為 `<crate>/src`）與完整路徑。
#[derive(Debug, Clone, PartialEq, Eq)]
struct TestFn {
    target: String,
    path: String,
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 去掉註解、字串與字元常值（保留換行與長度），讓後續只看程式結構。
fn sanitize(source: &str) -> Vec<u8> {
    let b = source.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let mut i = 0;
    while i < b.len() {
        let rest = &b[i..];
        if rest.starts_with(b"//") {
            let end = rest
                .iter()
                .position(|c| *c == b'\n')
                .map_or(b.len(), |n| i + n);
            blank(&mut out, i, end);
            i = end;
        } else if rest.starts_with(b"/*") {
            let (mut depth, mut j) = (0, i);
            while j < b.len() {
                if b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
        } else if (rest.starts_with(b"r\"") || rest.starts_with(b"r#"))
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let hashes = rest[1..].iter().take_while(|c| **c == b'#').count();
            if rest.get(1 + hashes) == Some(&b'"') {
                let mut closing = vec![b'"'];
                closing.extend(std::iter::repeat(b'#').take(hashes));
                let body = i + 2 + hashes;
                let end = b[body..]
                    .windows(closing.len())
                    .position(|w| w == closing.as_slice())
                    .map_or(b.len(), |n| body + n + closing.len());
                blank(&mut out, i, end);
                i = end;
            } else {
                i += 1;
            }
        } else if rest[0] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(b.len());
            blank(&mut out, i, end);
            i = end;
        } else if rest[0] == b'\'' {
            // 字元常值（'x'、'\n'）與生命週期（'a）以收尾單引號區分。
            let close = if rest.get(1) == Some(&b'\\') {
                rest[2..].iter().position(|c| *c == b'\'').map(|n| n + 2)
            } else if rest.get(2) == Some(&b'\'') {
                Some(2)
            } else {
                None
            };
            match close {
                Some(n) => {
                    blank(&mut out, i, i + n + 1);
                    i += n + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    out
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// 從 `at` 起讀出下一個識別字，回傳（識別字，結尾位置）。
fn ident_after(s: &[u8], mut at: usize) -> Option<(String, usize)> {
    while at < s.len() && s[at].is_ascii_whitespace() {
        at += 1;
    }
    let start = at;
    while at < s.len() && is_ident(s[at]) {
        at += 1;
    }
    (at > start).then(|| (String::from_utf8_lossy(&s[start..at]).into_owned(), at))
}

fn keyword_at(s: &[u8], at: usize, word: &str) -> bool {
    s[at..].starts_with(word.as_bytes())
        && (at == 0 || !is_ident(s[at - 1]))
        && !s.get(at + word.len()).is_some_and(|c| is_ident(*c))
}

/// 屬性路徑的最後一段是 `test`（`#[test]`、`#[tokio::test(...)]`、`#[proptest]` 以外的 test 形式）。
fn attribute_is_test(attribute: &str) -> bool {
    let path: String = attribute
        .trim()
        .chars()
        .take_while(|c| is_ident(*c as u8) || *c == ':')
        .collect();
    path.rsplit("::").next() == Some("test")
}

/// 掃描單一檔案，回傳其中測試函式的模組路徑（`prefix` 為檔案本身對應的模組路徑）。
fn scan_source(source: &str, prefix: &[String]) -> Vec<String> {
    let s = sanitize(source);
    let mut found = Vec::new();
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut pending_mod: Option<String> = None;
    let mut pending_test = false;
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'#' if s[i + 1..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'[') => {
                let open = i + 1 + s[i + 1..].iter().position(|c| *c == b'[').unwrap();
                let (mut level, mut j) = (0, open);
                while j < s.len() {
                    match s[j] {
                        b'[' => level += 1,
                        b']' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                let text = String::from_utf8_lossy(&s[open + 1..j.min(s.len())]).into_owned();
                if attribute_is_test(&text) {
                    pending_test = true;
                }
                i = j + 1;
            }
            b'{' => {
                depth += 1;
                if let Some(name) = pending_mod.take() {
                    stack.push((name, depth));
                }
                i += 1;
            }
            b'}' => {
                if stack.last().is_some_and(|(_, d)| *d == depth) {
                    stack.pop();
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b';' => {
                pending_mod = None;
                i += 1;
            }
            _ if keyword_at(&s, i, "mod") => match ident_after(&s, i + 3) {
                Some((name, end)) => {
                    pending_mod = Some(name);
                    i = end;
                }
                None => i += 3,
            },
            _ if keyword_at(&s, i, "fn") => match ident_after(&s, i + 2) {
                Some((name, end)) => {
                    if pending_test {
                        let mut path = prefix.to_vec();
                        path.extend(stack.iter().map(|(n, _)| n.clone()));
                        path.push(name);
                        found.push(path.join("::"));
                    }
                    pending_test = false;
                    i = end;
                }
                None => i += 2,
            },
            _ => i += 1,
        }
    }
    found
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// 檔案相對於目錄的模組路徑段（`mod.rs`、`lib.rs`、`main.rs` 不產生段）。
fn module_segments(relative: &Path) -> Vec<String> {
    let mut segments: Vec<String> = relative
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    if let Some(last) = segments.pop() {
        let stem = last.trim_end_matches(".rs");
        if !matches!(stem, "mod" | "lib" | "main") {
            segments.push(stem.to_owned());
        }
    }
    segments
}

/// 掃描 `crates/` 下全部測試原始碼。
fn collect_tests(root: &Path) -> Vec<TestFn> {
    let mut tests = Vec::new();
    let Ok(crates) = fs::read_dir(root.join("crates")) else {
        return tests;
    };
    for krate in crates.flatten() {
        let name = krate.file_name().to_string_lossy().into_owned();
        let mut files = Vec::new();
        rust_files(&krate.path().join("src"), &mut files);
        for file in files {
            let relative = file.strip_prefix(krate.path().join("src")).unwrap();
            let source = fs::read_to_string(&file).unwrap();
            for path in scan_source(&source, &module_segments(relative)) {
                tests.push(TestFn {
                    target: format!("{name}/src"),
                    path,
                });
            }
        }
        let tests_dir = krate.path().join("tests");
        let mut files = Vec::new();
        rust_files(&tests_dir, &mut files);
        for file in files {
            let relative = file.strip_prefix(&tests_dir).unwrap();
            let mut parts = relative.iter();
            let first = parts.next().unwrap().to_string_lossy().into_owned();
            let (target, segments) = if relative.components().count() == 1 {
                (first.trim_end_matches(".rs").to_owned(), Vec::new())
            } else {
                // tests/<目錄>/…：屬於目錄同名的目標，模組路徑為目錄內的相對路徑。
                let inner: PathBuf = parts.collect();
                (first, module_segments(&inner))
            };
            let source = fs::read_to_string(&file).unwrap();
            for path in scan_source(&source, &segments) {
                tests.push(TestFn {
                    target: format!("{name}/{target}"),
                    path,
                });
            }
        }
    }
    tests
}

fn words_after_separator(command: &str) -> Vec<String> {
    let words: Vec<&str> = command.split_ascii_whitespace().collect();
    words
        .iter()
        .position(|w| *w == "--")
        .map(|at| words[at + 1..].iter().map(|w| (*w).to_owned()).collect())
        .unwrap_or_default()
}

/// integration 命令中測試端的 `--skip <名稱>` 清單（依出現順序）。
fn skip_names(command: &str) -> Vec<String> {
    let words = words_after_separator(command);
    words
        .windows(2)
        .filter(|pair| pair[0] == "--skip")
        .map(|pair| pair[1].clone())
        .collect()
}

/// integration-slow 命令中測試端的位置過濾字（依出現順序）。
fn filter_names(command: &str) -> Vec<String> {
    words_after_separator(command)
}

/// integration-slow 命令中的 `--test <目標>` 清單。
fn slow_targets(command: &str) -> Vec<String> {
    let words: Vec<&str> = command
        .split_ascii_whitespace()
        .take_while(|w| *w != "--")
        .collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "--test")
        .map(|pair| pair[1].to_owned())
        .collect()
}

/// 檢查兩個 gate 命令的拆分是否完整；回傳全部違規描述。
fn check_split(
    integration: &str,
    slow: &str,
    tests: &[TestFn],
    target_file_exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut errors = Vec::new();
    let skips = skip_names(integration);
    let filters = filter_names(slow);
    let skip_set: BTreeSet<_> = skips.iter().collect();
    let filter_set: BTreeSet<_> = filters.iter().collect();
    if skip_set.len() != skips.len() {
        errors.push("integration 的 --skip 清單有重複".to_owned());
    }
    if filter_set.len() != filters.len() {
        errors.push("integration-slow 的位置過濾字有重複".to_owned());
    }
    if skip_set != filter_set {
        errors.push(format!(
            "integration 的 --skip 與 integration-slow 的過濾字不一致：{skips:?} vs {filters:?}"
        ));
    }
    let targets = slow_targets(slow);
    for target in &targets {
        if !target_file_exists(target) {
            errors.push(format!("integration-slow 的目標檔案不存在：{target}"));
        }
    }
    for name in &skip_set {
        let hits: Vec<_> = tests
            .iter()
            .filter(|t| t.path.contains(name.as_str()))
            .collect();
        if hits.is_empty() {
            errors.push(format!("名稱 {name} 沒有對應到任何現存測試"));
        }
        for hit in hits {
            let covered = hit
                .target
                .strip_prefix("thala-daemon/")
                .is_some_and(|t| targets.iter().any(|x| x == t));
            if !covered {
                errors.push(format!(
                    "名稱 {name} 命中 {}::{}，其目標不在 integration-slow 內",
                    hit.target, hit.path
                ));
            }
        }
    }
    errors
}

fn gate_command(root: &Path, id: &str) -> String {
    let path = root.join(format!(".thala/gates/{id}.json"));
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(value["id"], id);
    value["how_to_execute"].as_str().unwrap().to_owned()
}

fn repo_errors() -> Vec<String> {
    let root = repo_root();
    let integration = gate_command(&root, "integration");
    let slow = gate_command(&root, "integration-slow");
    let tests = collect_tests(&root);
    check_split(&integration, &slow, &tests, |target| {
        root.join(format!("crates/thala-daemon/tests/{target}.rs"))
            .is_file()
            || root
                .join(format!("crates/thala-daemon/tests/{target}/main.rs"))
                .is_file()
    })
}

#[test]
fn m6_gate_split_covers_every_skipped_test() {
    let errors = repo_errors();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn m6_gate_split_commands_pass_gate_runner_validation() {
    let root = repo_root();
    for id in ["integration", "integration-slow"] {
        let value: serde_json::Value = serde_json::from_slice(
            &fs::read(root.join(format!(".thala/gates/{id}.json"))).unwrap(),
        )
        .unwrap();
        thala_daemon::gate_runner::validate_cargo_test_definition(
            value["how_to_execute"].as_str().unwrap(),
            value["required_environment"].as_str().unwrap(),
        )
        .unwrap_or_else(|error| panic!("{id}: {error}"));
        assert_eq!(value["ship_required"], true);
    }
}

#[test]
fn m6_gate_split_scanner_finds_expected_tests() {
    let root = repo_root();
    let tests = collect_tests(&root);
    assert!(tests
        .iter()
        .any(|t| { t.target == "thala-daemon/release" && t.path.starts_with("lifecycle::c8_d") }));
    // thala-init 的 lifecycle_tests 不得被 `lifecycle::` 名稱命中。
    assert!(tests
        .iter()
        .any(|t| t.target == "thala-init/src" && t.path.contains("lifecycle_tests::")));
}

// ---- 反例：記憶體內的合成 JSON 命令與合成原始碼，檢查必須失敗 ----

const INTEGRATION: &str = "cargo test --workspace -- --skip slow_a --skip mod_b::slow_b";
const SLOW: &str = "cargo test -p thala-daemon --test heavy -- slow_a mod_b::slow_b";

fn synthetic_tests() -> Vec<TestFn> {
    scan_source(
        "mod mod_b { #[test] fn slow_b() {} }\n#[tokio::test]\nasync fn slow_a() {}\n",
        &[],
    )
    .into_iter()
    .map(|path| TestFn {
        target: "thala-daemon/heavy".into(),
        path,
    })
    .collect()
}

#[test]
fn synthetic_valid_split_passes() {
    let tests = synthetic_tests();
    assert_eq!(tests.len(), 2);
    assert_eq!(
        check_split(INTEGRATION, SLOW, &tests, |_| true),
        Vec::<String>::new()
    );
}

#[test]
fn synthetic_mismatched_lists_fail() {
    let slow = "cargo test -p thala-daemon --test heavy -- slow_a";
    let errors = check_split(INTEGRATION, slow, &synthetic_tests(), |_| true);
    assert!(errors.iter().any(|e| e.contains("不一致")), "{errors:?}");
}

#[test]
fn synthetic_same_name_in_other_target_fails() {
    let mut tests = synthetic_tests();
    tests.push(TestFn {
        target: "thala-daemon/other".into(),
        path: "x::slow_a_variant".into(),
    });
    let errors = check_split(INTEGRATION, SLOW, &tests, |_| true);
    assert!(
        errors.iter().any(|e| e.contains("不在 integration-slow")),
        "{errors:?}"
    );
}

#[test]
fn synthetic_name_without_test_fails() {
    let tests: Vec<_> = synthetic_tests()
        .into_iter()
        .filter(|t| t.path != "slow_a")
        .collect();
    let errors = check_split(INTEGRATION, SLOW, &tests, |_| true);
    assert!(errors.iter().any(|e| e.contains("沒有對應")), "{errors:?}");
}

#[test]
fn synthetic_missing_target_file_fails() {
    let errors = check_split(INTEGRATION, SLOW, &synthetic_tests(), |_| false);
    assert!(
        errors.iter().any(|e| e.contains("目標檔案不存在")),
        "{errors:?}"
    );
}

#[test]
fn synthetic_duplicate_names_fail() {
    let integration = format!("{INTEGRATION} --skip slow_a");
    let errors = check_split(&integration, SLOW, &synthetic_tests(), |_| true);
    assert!(errors.iter().any(|e| e.contains("重複")), "{errors:?}");
}

#[test]
fn scanner_ignores_comments_strings_and_non_test_fns() {
    let source = "// #[test] fn commented() {}\nfn helper() { let s = \"#[test] fn s() {}\"; let c = '{'; }\n#[test]\nfn real() {}\n#[cfg(test)]\nmod tests { #[test] fn inner() {} }\n";
    assert_eq!(scan_source(source, &[]), ["real", "tests::inner"]);
}
