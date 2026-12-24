//! F-JPX4 lint 守護（規格 §10.5 第 5 點、§10.6 第 5 點、§12.2）：
//! 原始碼掃描 `jev.rs`，保證 curl argv、環境與 stdin 寫入強制走 CONNECT 代理，
//! 且禁止繞過或變更連線目標的旗標。
//!
//! WP14-35（規格 §10.3 第 6 點、§10.5 第 2 點；F-SHD3、F-JPV7）：掃描 `crates/` 下所有生產
//! 原始碼（排除 `tests/` 與 `#[cfg(test)]` 區塊），守護 shadow 表與契約型別的引用白名單、
//! 端點／curl 子程序／金鑰路徑只在 `jev.rs`（金鑰路徑另允許 `key.rs`）、Core 與
//! `next_step.rs`／`launch.rs`／`harvest.rs` 不引用 provider 模組、kind→實作只在
//! `build_provider_table` 本體。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const FORBIDDEN_FLAGS: &[&str] = &[
    "--noproxy",
    "--preproxy",
    "--socks4",
    "--socks5",
    "--connect-to",
    "--resolve",
    "--unix-socket",
    "--interface",
    "--cacert",
    "--capath",
    "-k",
    "--insecure",
];

/// 切除 test-support 與單元測試區塊後的程式碼分區。
#[derive(Debug, Default)]
pub struct SourcePartition {
    pub production: String,
    pub test_support: String,
}

/// 尋找 Rust 語法區塊結尾（以大括號平衡或分號判定）。
fn find_block_end(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut brace_idx = None;
    let mut semi_idx = None;

    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                brace_idx = Some(i);
                break;
            }
            b';' if brace_idx.is_none() => {
                semi_idx = Some(i);
                break;
            }
            _ => i += 1,
        }
    }

    if let Some(semi) = semi_idx {
        return (semi + 1).min(source.len());
    }

    let Some(brace_start) = brace_idx else {
        return source.len();
    };

    let mut depth = 0;
    let mut in_str = false;
    let mut escape = false;

    for (idx, &byte) in bytes.iter().enumerate().skip(brace_start) {
        if escape {
            escape = false;
            continue;
        }
        if byte == b'\\' {
            escape = true;
            continue;
        }
        if byte == b'"' {
            in_str = !in_str;
            continue;
        }
        if !in_str {
            if byte == b'{' {
                depth += 1;
            } else if byte == b'}' {
                depth -= 1;
                if depth == 0 {
                    return (idx + 1).min(source.len());
                }
            }
        }
    }

    source.len()
}

/// 將 `jev.rs` 原始碼切分為生產代碼與被切除的 test-support / test 區塊。
pub fn partition_jev_source(source: &str) -> SourcePartition {
    let mut cut_ranges = Vec::new();

    // 1. 尋找所有 #[cfg(feature = "test-support")] 區塊
    let test_support_attr = "#[cfg(feature = \"test-support\")]";
    let mut search_idx = 0;
    while let Some(pos) = source[search_idx..].find(test_support_attr) {
        let actual_pos = search_idx + pos;
        let end = find_block_end(source, actual_pos);
        cut_ranges.push((actual_pos, end));
        search_idx = end;
    }

    // 2. 尋找 for_test 專用之輔助函式 curl_argv_with_extra
    let helper_target = "fn curl_argv_with_extra";
    if let Some(pos) = source.find(helper_target) {
        // 若該函式上方緊鄰 #[cfg(unix)]，一併包含進切除範圍
        let line_start = source[..pos].rfind("#[cfg(unix)]").unwrap_or(pos);
        let end = find_block_end(source, pos);
        cut_ranges.push((line_start, end));
    }

    // 3. 尋找單元測試區塊 #[cfg(test)] mod tests
    let test_mod_target = "mod tests";
    if let Some(pos) = source.find(test_mod_target) {
        let attr_start = source[..pos].rfind("#[cfg(test)]").unwrap_or(pos);
        let end = find_block_end(source, pos);
        cut_ranges.push((attr_start, end));
    }

    cut_ranges.sort_by_key(|&(start, _)| start);

    let mut production = String::with_capacity(source.len());
    let mut test_support = String::with_capacity(source.len());
    let mut last_idx = 0;

    for (start, end) in cut_ranges {
        if start > last_idx {
            production.push_str(&source[last_idx..start]);
        }
        test_support.push_str(&source[start..end]);
        test_support.push('\n');
        last_idx = end.max(last_idx);
    }
    if last_idx < source.len() {
        production.push_str(&source[last_idx..]);
    }

    SourcePartition {
        production,
        test_support,
    }
}

/// 從生產程式碼中提取 `curl_argv` 定義並解析其傳回的參數字串陣列。
fn extract_curl_argv_tokens(production_source: &str) -> Result<Vec<String>, String> {
    let fn_marker = "fn curl_argv(";
    let Some(fn_pos) = production_source.find(fn_marker) else {
        return Err("missing fn curl_argv definition in production code".to_owned());
    };
    let fn_end = find_block_end(production_source, fn_pos);
    let fn_body = &production_source[fn_pos..fn_end];

    let Some(arr_start) = fn_body.find('[') else {
        return Err("missing argv array in curl_argv".to_owned());
    };
    let Some(arr_end) = fn_body.rfind(']') else {
        return Err("unclosed argv array in curl_argv".to_owned());
    };
    let arr_content = &fn_body[arr_start + 1..arr_end];

    let mut tokens = Vec::new();
    for line in arr_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        // 提取字串字面量（包含 format! 內的常數字串）
        if let Some(first_quote) = trimmed.find('"') {
            if let Some(second_quote) = trimmed[first_quote + 1..].find('"') {
                let token = &trimmed[first_quote + 1..first_quote + 1 + second_quote];
                tokens.push(token.to_owned());
            }
        }
    }

    Ok(tokens)
}

/// 提取所有的 .env("KEY", ...) 呼叫中的 KEY 集合。
fn extract_env_keys(production_source: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut cursor = 0;
    while let Some(pos) = production_source[cursor..].find(".env(") {
        let actual_pos = cursor + pos + ".env(".len();
        let rest = &production_source[actual_pos..];
        if let Some(first_quote) = rest.find('"') {
            let inner = &rest[first_quote + 1..];
            if let Some(second_quote) = inner.find('"') {
                let key = &inner[..second_quote];
                keys.insert(key.to_owned());
            }
        }
        cursor = actual_pos;
    }
    keys
}

/// 掃描 `jev.rs` 原始碼並回傳所有違規清單（空向量即表示通過）。
pub fn verify_jev_source(source: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let partition = partition_jev_source(source);

    // 1. 斷言 --cacert / --resolve 必須出現在切除後的 test-support 區塊內
    if !partition.test_support.contains("\"--cacert\"") {
        violations.push("test-support code must contain \"--cacert\"".to_owned());
    }
    if !partition.test_support.contains("\"--resolve\"") {
        violations.push("test-support code must contain \"--resolve\"".to_owned());
    }

    // 2. 斷言生產代碼絕不可出現 --cacert 或 --resolve
    if partition.production.contains("\"--cacert\"") {
        violations.push("production code must not contain \"--cacert\"".to_owned());
    }
    if partition.production.contains("\"--resolve\"") {
        violations.push("production code must not contain \"--resolve\"".to_owned());
    }

    // 3. 掃描生產代碼中的 curl_argv
    match extract_curl_argv_tokens(&partition.production) {
        Ok(argv) => {
            if argv.first().map(String::as_str) != Some("-q") {
                violations.push(format!(
                    "first argv element must be \"-q\", got {:?}",
                    argv.first()
                ));
            }

            let proxy_count = argv.iter().filter(|arg| arg.as_str() == "--proxy").count();
            if proxy_count != 1 {
                violations.push(format!(
                    "\"--proxy\" must appear exactly once, got {proxy_count}"
                ));
            } else if let Some(proxy_idx) = argv.iter().position(|arg| arg == "--proxy") {
                let next_val = argv.get(proxy_idx + 1);
                if !next_val.is_some_and(|val| val.starts_with("http://127.0.0.1:")) {
                    violations.push(format!(
                        "value following \"--proxy\" must start with http://127.0.0.1:, got {next_val:?}"
                    ));
                }
            }

            if !argv.iter().any(|arg| arg == "--proxytunnel") {
                violations.push("argv must contain \"--proxytunnel\"".to_owned());
            }

            if let Some(proto_idx) = argv.iter().position(|arg| arg == "--proto") {
                if argv.get(proto_idx + 1).map(String::as_str) != Some("=https") {
                    violations.push(format!(
                        "\"--proto\" must be followed by \"=https\", got {:?}",
                        argv.get(proto_idx + 1)
                    ));
                }
            } else {
                violations.push("argv must contain \"--proto\"".to_owned());
            }

            if let Some(redir_idx) = argv.iter().position(|arg| arg == "--proto-redir") {
                if argv.get(redir_idx + 1).map(String::as_str) != Some("=https") {
                    violations.push(format!(
                        "\"--proto-redir\" must be followed by \"=https\", got {:?}",
                        argv.get(redir_idx + 1)
                    ));
                }
            } else {
                violations.push("argv must contain \"--proto-redir\"".to_owned());
            }

            if let Some(max_redir_idx) = argv.iter().position(|arg| arg == "--max-redirs") {
                if argv.get(max_redir_idx + 1).map(String::as_str) != Some("0") {
                    violations.push(format!(
                        "\"--max-redirs\" must be followed by \"0\", got {:?}",
                        argv.get(max_redir_idx + 1)
                    ));
                }
            } else {
                violations.push("argv must contain \"--max-redirs\"".to_owned());
            }
        }
        Err(err) => violations.push(err),
    }

    // 4. 掃描生產代碼中是否包含任何禁止旗標
    for &flag in FORBIDDEN_FLAGS {
        let quoted = format!("\"{flag}\"");
        if partition.production.contains(&quoted) {
            violations.push(format!("production code contains forbidden flag {flag:?}"));
        }
    }

    // 5. 檢查子程序環境：必須包含 env_clear()，且 .env( 只出現 PATH 與 LANG 兩鍵
    if !partition.production.contains(".env_clear()") {
        violations.push("command setup must call .env_clear()".to_owned());
    }

    let env_keys = extract_env_keys(&partition.production);
    let expected_keys: BTreeSet<String> = ["PATH", "LANG"].into_iter().map(str::to_owned).collect();
    if env_keys != expected_keys {
        violations.push(format!(
            "environment keys must be strictly {{PATH, LANG}}, got {env_keys:?}"
        ));
    }

    // 6. 檢查 stdin 寫入：只經 write_curl_header，不得直接調用 stdin.write
    if !partition.production.contains("write_curl_header") {
        violations.push("stdin writing must use write_curl_header".to_owned());
    }
    if partition.production.contains("stdin.write")
        || partition.production.contains("stdin.write_all")
    {
        violations
            .push("direct write to stdin detected; must only use write_curl_header".to_owned());
    }

    violations
}

#[test]
fn m5_jpx4_curl_argv_forces_proxy_lint() {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/judgment_provider/jev.rs");
    let source = std::fs::read_to_string(&source_path).expect("read jev.rs source");
    let violations = verify_jev_source(&source);
    assert!(
        violations.is_empty(),
        "F-JPX4 lint failed with violations: {violations:#?}"
    );
}

#[test]
fn m5_wp14_jpx4_lint_detects_injected_flag() {
    let source_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/judgment_provider/jev.rs");
    let source = std::fs::read_to_string(&source_path).expect("read jev.rs source");

    // 1. 注入 --noproxy 到生產代碼
    let injected_noproxy = source.replace(
        "\"--proxytunnel\".to_owned(),",
        "\"--proxytunnel\".to_owned(),\n\"--noproxy\".to_owned(),",
    );
    let violations = verify_jev_source(&injected_noproxy);
    assert!(
        violations.iter().any(|v| v.contains("--noproxy")),
        "lint must detect injected --noproxy, got: {violations:#?}"
    );

    // 2. 注入未授權環境變數
    let injected_env = source.replace(
        ".env(\"LANG\", \"C\")",
        ".env(\"LANG\", \"C\").env(\"HTTP_PROXY\", \"bad\")",
    );
    let violations_env = verify_jev_source(&injected_env);
    assert!(
        violations_env.iter().any(|v| v.contains("HTTP_PROXY")),
        "lint must detect injected environment key, got: {violations_env:#?}"
    );

    // 3. 破壞 argv 第一個元素（拿掉 -q）
    let broken_first_arg = source.replace("\"-q\".to_owned(),", "");
    let violations_first = verify_jev_source(&broken_first_arg);
    assert!(
        violations_first
            .iter()
            .any(|v| v.contains("first argv element")),
        "lint must detect missing -q as first arg, got: {violations_first:#?}"
    );

    // 4. 破壞 --proxy 目標（改成非 127.0.0.1）
    let broken_proxy = source.replace(
        "format!(\"http://127.0.0.1:{proxy_port}\")",
        "format!(\"http://10.0.0.1:{proxy_port}\")",
    );
    let violations_proxy = verify_jev_source(&broken_proxy);
    assert!(
        violations_proxy.iter().any(|v| v.contains("http://127.0.0.1:")),
        "lint must detect proxy target not starting with http://127.0.0.1:, got: {violations_proxy:#?}"
    );

    // 5. 拿掉 --proxytunnel
    let no_tunnel = source.replace("\"--proxytunnel\".to_owned(),", "");
    let violations_tunnel = verify_jev_source(&no_tunnel);
    assert!(
        violations_tunnel
            .iter()
            .any(|v| v.contains("--proxytunnel")),
        "lint must detect missing --proxytunnel, got: {violations_tunnel:#?}"
    );
}

// ---------------------------------------------------------------------------
// WP14-35：F-SHD3（x8_core_never_reads_shadow_tables_lint）與
// F-JPV7（m5_jpv7_provider_single_registration_point_lint）原始碼掃描
// ---------------------------------------------------------------------------

/// 一個生產原始碼檔（`rel` 為相對於 repo 根的 `crates/...` 路徑；`text` 已把
/// `#[cfg(test)]` 區塊替換為空白，行號與位元組偏移保持不變）。
struct SourceFile {
    rel: String,
    text: String,
}

/// shadow 表名（`judgment_shadow_*`、`judgment_provider_calls`）。
const SHADOW_TABLE_TOKENS: &[&str] = &["judgment_shadow_", "judgment_provider_calls"];
/// shadow 契約型別與 provider 介面名（規格 §10.3 第 6 點）。
const SHADOW_TYPE_TOKENS: &[&str] = &[
    "ShadowInputRecord",
    "ShadowResultRecord",
    "JudgmentProviderPort",
];
/// shadow 表與契約型別允許出現的檔案（規格 §10.3 第 6 點；thala-domain 為契約定義處）。
const SHADOW_ALLOWED: &[&str] = &[
    "crates/thala-daemon/src/shadow.rs",
    "crates/thala-daemon/src/judgment_provider/",
    "crates/thala-store/src/write.rs",
    "crates/thala-store/src/facts.rs",
    "crates/thala-store/src/schema.rs",       // 表定義處
    "crates/thala-store/src/immutability.rs", // 觸發器定義處
    "crates/thala-daemon/src/cli_m5/shadow.rs",
    "crates/thala-daemon/src/cli_m5/report.rs",
    "crates/thala-daemon/src/cli_m5/trial_preflight.rs", // CLI 讀取者
    "crates/thala-domain/",
];
/// Core 不得引用的檔案（basename 比對，須位於 `crates/*/src/`）。
const CORE_FILES: &[&str] = &["next_step.rs", "launch.rs", "harvest.rs"];
/// `core_loop.rs` 中允許與 shadow 相關的掛點函式名（§13.4；以白名單函式名比對）。
const CORE_LOOP_HOOKS: &[&str] = &["m5_shadow_worker_lifecycle", "m5_shadow_after_dispatch"];
/// JEV host 只在 domain 常數定義處出現；呼叫端一律引用該常數。
const ENDPOINT_TOKENS: &[&str] = &["api.typesafe.ai"];
const ENDPOINT_HOST_FILE: &str = "crates/thala-domain/src/judgment_provider.rs";
/// curl 子程序（字串常數或以 `/curl` 結尾的路徑常數）只允許在 `jev.rs` 與 `copilot.rs`（M6 額度查詢，非 JEV 呼叫）。
const CURL_TOKENS: &[&str] = &["\"curl\"", "/curl\""];
/// 金鑰路徑只允許在 `jev.rs` 與 `key.rs`。
const KEY_PATH_TOKENS: &[&str] = &["/run/thala/cred/jev", "jev/key"];
const JEV_FILE: &str = "crates/thala-daemon/src/judgment_provider/jev.rs";
const COPILOT_FILE: &str = "crates/thala-daemon/src/agents/copilot.rs";
const KEY_FILE: &str = "crates/thala-daemon/src/judgment_provider/key.rs";
const PROVIDER_MOD_FILE: &str = "crates/thala-daemon/src/judgment_provider/mod.rs";

/// 收集 `crates/` 下所有 `.rs`，略過 `tests/`、`target/` 與隱藏目錄。
fn load_crate_sources() -> Vec<SourceFile> {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .to_path_buf();
    let mut out = Vec::new();
    collect_rust_sources(&crates_dir, "crates/", &mut out);
    out
}

fn collect_rust_sources(dir: &Path, rel_prefix: &str, out: &mut Vec<SourceFile>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read crates directory")
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if path.is_dir() {
            if name == "tests" || name == "target" || name.starts_with('.') {
                continue;
            }
            collect_rust_sources(&path, &format!("{rel_prefix}{name}/"), out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).expect("read rust source");
            out.push(SourceFile {
                rel: format!("{rel_prefix}{name}"),
                text: blank_cfg_test_blocks(&source),
            });
        }
    }
}

/// 判定 `#[cfg(..)]` 述詞是否為測試專用：去掉字串後含 `test` 識別字，且不含 `not(test`、
/// 不含 `feature`（含 test-support 的條件保守地保留掃描）。
fn is_test_only_cfg(attr: &str) -> bool {
    let mut code = String::new();
    let mut in_str = false;
    for ch in attr.chars() {
        if ch == '"' {
            in_str = !in_str;
        } else if !in_str {
            code.push(ch);
        }
    }
    if code.contains("not(test") || code.contains("feature") {
        return false;
    }
    code.split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .any(|word| word == "test")
}

/// 把所有測試專用 `#[cfg(..)]` 項目（含 `#[cfg(test)] mod tests { .. }`）替換為空白，保留換行，
/// 使行號與位元組偏移不變。
fn blank_cfg_test_blocks(source: &str) -> String {
    let mut bytes = source.as_bytes().to_vec();
    let mut from = 0;
    while let Some(pos) = source[from..].find("#[cfg(") {
        let start = from + pos;
        let attr_end = source[start..]
            .find(']')
            .map_or(source.len(), |p| start + p + 1);
        if !is_test_only_cfg(&source[start..attr_end]) {
            from = start + "#[cfg(".len();
            continue;
        }
        let end = find_block_end(source, start).max(attr_end);
        for byte in &mut bytes[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        from = end;
    }
    String::from_utf8(bytes).expect("blanking keeps valid UTF-8")
}

/// 去掉行尾 `//` 註解；略過字串與字元字面量內的 `//`（例如 `https://`）與 `'"'`。
fn code_part(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_str => i += 2,
            b'\''
                if !in_str
                    && bytes.get(i + 1) == Some(&b'"')
                    && bytes.get(i + 2) == Some(&b'\'') =>
            {
                i += 3;
            }
            b'"' => {
                in_str = !in_str;
                i += 1;
            }
            b'/' if !in_str && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => i += 1,
        }
    }
    line
}

/// 逐行找出含 `token` 的生產程式碼行（略過註解），回傳 (行號, 行首位元組偏移, 程式碼文字)。
fn token_hits<'a>(text: &'a str, token: &str) -> Vec<(usize, usize, &'a str)> {
    let mut hits = Vec::new();
    let mut offset = 0;
    for (idx, line) in text.split('\n').enumerate() {
        let code = code_part(line);
        if code.contains(token) {
            hits.push((idx + 1, offset, code));
        }
        offset += line.len() + 1;
    }
    hits
}

fn path_allowed(rel: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|entry| {
        if entry.ends_with('/') {
            rel.starts_with(entry)
        } else {
            rel == *entry
        }
    })
}

fn basename(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn is_core_file(rel: &str) -> bool {
    rel.contains("/src/") && CORE_FILES.contains(&basename(rel))
}

/// F-SHD3：shadow 表與契約型別只出現在白名單；Core、`next_step.rs`、`launch.rs`、
/// `harvest.rs` 不得出現；`core_loop.rs` 只能在 shadow 掛點函式名那一行出現。
fn check_shadow_tables(files: &[SourceFile]) -> Vec<String> {
    let mut violations = Vec::new();
    for file in files {
        let is_core_loop = file.rel.ends_with("/thala-daemon/src/core_loop.rs");
        for token in SHADOW_TABLE_TOKENS.iter().chain(SHADOW_TYPE_TOKENS) {
            for (line_no, _, line) in token_hits(&file.text, token) {
                let violated = if is_core_file(&file.rel) {
                    true
                } else if is_core_loop {
                    !CORE_LOOP_HOOKS.iter().any(|hook| line.contains(hook))
                } else {
                    !path_allowed(&file.rel, SHADOW_ALLOWED)
                };
                if violated {
                    violations.push(format!(
                        "{}:{line_no}: shadow token {token:?} outside allowed set",
                        file.rel
                    ));
                }
            }
        }
    }
    violations
}

/// F-JPV7：端點／curl／金鑰路徑的白名單；Core 不引用 provider 模組；`JudgmentProviderKind`
/// 的 kind→實作對應只在 `build_provider_table` 本體；`build_provider_table` 唯一定義。
fn check_provider_registration(files: &[SourceFile]) -> Vec<String> {
    let mut violations = Vec::new();

    for (rule, tokens, allowed) in [
        ("endpoint host", ENDPOINT_TOKENS, &[ENDPOINT_HOST_FILE][..]),
        (
            "curl subprocess",
            CURL_TOKENS,
            &[JEV_FILE, COPILOT_FILE][..],
        ),
        ("key path", KEY_PATH_TOKENS, &[JEV_FILE, KEY_FILE][..]),
    ] {
        for file in files {
            for token in tokens {
                for (line_no, _, _) in token_hits(&file.text, token) {
                    if !path_allowed(&file.rel, allowed) {
                        violations.push(format!(
                            "{}:{line_no}: {rule} token {token:?} outside allowed set",
                            file.rel
                        ));
                    }
                }
            }
        }
    }

    // Core 與 next_step／launch／harvest 不引用 provider 模組；core_loop 只允許掛點行。
    for file in files {
        let is_core_loop = file.rel.ends_with("/thala-daemon/src/core_loop.rs");
        if !is_core_file(&file.rel) && !is_core_loop {
            continue;
        }
        for (line_no, _, line) in token_hits(&file.text, "judgment_provider") {
            let allowed_hook = is_core_loop && CORE_LOOP_HOOKS.iter().any(|h| line.contains(h));
            if !allowed_hook {
                violations.push(format!(
                    "{}:{line_no}: Core must not reference the provider module",
                    file.rel
                ));
            }
        }
    }

    // build_provider_table 唯一定義，且位於 mod.rs。
    let definition = "fn build_provider_table(";
    let definitions: Vec<&str> = files
        .iter()
        .filter(|file| file.text.contains(definition))
        .map(|file| file.rel.as_str())
        .collect();
    if definitions != [PROVIDER_MOD_FILE] {
        violations.push(format!(
            "build_provider_table must be defined exactly once in mod.rs, got {definitions:?}"
        ));
    }
    let body = files
        .iter()
        .find(|file| file.rel == PROVIDER_MOD_FILE)
        .and_then(|file| {
            let start = file.text.find(definition)?;
            Some((start, find_block_end(&file.text, start)))
        });

    // kind→實作對應：JevJudgmentPort（實作型別）與 `JudgmentProviderKind::Jev =>` 臂，
    // 除 jev.rs 自身外，只能出現在 build_provider_table 本體（use 匯出行除外）。
    let Some((body_start, body_end)) = body else {
        violations.push("build_provider_table body not found in mod.rs".to_owned());
        return violations;
    };
    for file in files {
        if file.rel == JEV_FILE {
            continue;
        }
        for token in ["JevJudgmentPort", "JudgmentProviderKind::Jev =>"] {
            for (line_no, offset, line) in token_hits(&file.text, token) {
                let trimmed = line.trim_start();
                let is_reexport = trimmed.starts_with("pub use ") || trimmed.starts_with("use ");
                let in_body =
                    file.rel == PROVIDER_MOD_FILE && offset >= body_start && offset < body_end;
                if !(in_body || (is_reexport && token == "JevJudgmentPort")) {
                    violations.push(format!(
                        "{}:{line_no}: kind→implementation token {token:?} outside build_provider_table",
                        file.rel
                    ));
                }
            }
        }
    }

    violations
}

fn source_by_rel<'a>(files: &'a [SourceFile], rel: &str) -> &'a SourceFile {
    files
        .iter()
        .find(|file| file.rel == rel)
        .unwrap_or_else(|| panic!("scan must cover {rel}"))
}

#[test]
fn x8_core_never_reads_shadow_tables_lint() {
    let files = load_crate_sources();
    // 防止路徑錯誤造成空掃描而假綠。
    for rel in [
        "crates/thala-daemon/src/core_loop.rs",
        "crates/thala-daemon/src/launch.rs",
        "crates/thala-daemon/src/harvest.rs",
        "crates/thala-domain/src/next_step.rs",
        "crates/thala-store/src/write.rs",
        JEV_FILE,
    ] {
        source_by_rel(&files, rel);
    }
    let violations = check_shadow_tables(&files);
    assert!(
        violations.is_empty(),
        "F-SHD3 shadow-table lint failed: {violations:#?}"
    );
}

#[test]
fn m5_jpv7_provider_single_registration_point_lint() {
    let files = load_crate_sources();
    for rel in [
        JEV_FILE,
        KEY_FILE,
        PROVIDER_MOD_FILE,
        "crates/thala-daemon/src/core_loop.rs",
    ] {
        source_by_rel(&files, rel);
    }
    let violations = check_provider_registration(&files);
    assert!(
        violations.is_empty(),
        "F-JPV7 provider registration lint failed: {violations:#?}"
    );
}

#[test]
fn m5_wp14_lint_detects_forbidden_reference() {
    let file = |rel: &str, text: &str| SourceFile {
        rel: rel.to_owned(),
        text: text.to_owned(),
    };

    // 假的 next_step 文字引用 shadow 表必須報違規。
    let forbidden = [file(
        "crates/thala-domain/src/next_step.rs",
        "fn derive() { let _ = \"judgment_shadow_inputs\"; }\n",
    )];
    let violations = check_shadow_tables(&forbidden);
    assert!(
        violations.iter().any(|v| v.contains("next_step.rs")),
        "lint must flag shadow table in next_step, got: {violations:#?}"
    );

    // 同一引用在白名單檔案內不報違規（確認掃描不是全部誤報）。
    let allowed = [file(
        "crates/thala-store/src/facts.rs",
        "const Q: &str = \"SELECT 1 FROM judgment_shadow_inputs\";\n",
    )];
    assert!(check_shadow_tables(&allowed).is_empty());

    // harvest 引用 provider 模組必須報違規。
    let provider_ref = [file(
        "crates/thala-daemon/src/harvest.rs",
        "use crate::judgment_provider::build_provider_table;\n",
    )];
    assert!(
        check_provider_registration(&provider_ref)
            .iter()
            .any(|v| v.contains("harvest.rs")),
        "lint must flag provider module reference in harvest"
    );

    // curl 出現在 discovery.rs 仍是違規；出現在 jev.rs 與 copilot.rs 不是。
    let curl_text = "const C: &str = \"curl\";\n";
    assert!(check_provider_registration(&[file(
        "crates/thala-daemon/src/discovery.rs",
        curl_text
    )])
    .iter()
    .any(|v| v.contains("discovery.rs") && v.contains("curl subprocess")));
    for allowed_file in [JEV_FILE, COPILOT_FILE] {
        assert!(
            !check_provider_registration(&[file(allowed_file, curl_text)])
                .iter()
                .any(|v| v.contains("curl subprocess")),
            "{allowed_file}"
        );
    }
    // copilot.rs 出現 JEV 端點或金鑰路徑仍是違規。
    for text in [
        "const E: &str = \"api.typesafe.ai\";\n",
        "const K: &str = \"/run/thala/cred/jev\";\n",
    ] {
        assert!(
            check_provider_registration(&[file(COPILOT_FILE, text)])
                .iter()
                .any(|v| v.contains("copilot.rs")),
            "{text}"
        );
    }

    // 測試專用區塊、整行註解與行尾註解不列入掃描；行號保持。
    let blanked = blank_cfg_test_blocks(
        "// judgment_shadow_inputs\n#[cfg(all(test, unix))]\nmod tests {\n    const X: &str = \"judgment_shadow_inputs\";\n}\nlet a = 1; // judgment_shadow_inputs\nfn y() {}\n",
    );
    assert!(token_hits(&blanked, "judgment_shadow_").is_empty());
    assert_eq!(blanked.matches('\n').count(), 7);

    // `not(test)` 與 test-support feature 區塊仍是生產程式碼，必須保留掃描。
    let production = blank_cfg_test_blocks(
        "#[cfg(not(test))]\nfn p() { let _ = \"judgment_shadow_inputs\"; }\n#[cfg(feature = \"test-support\")]\nfn q() { let _ = \"judgment_shadow_inputs\"; }\n",
    );
    assert_eq!(token_hits(&production, "judgment_shadow_").len(), 2);

    // 字串內的 `//`（URL）不可被當成註解切掉。
    assert_eq!(
        code_part("let u = \"https://api.typesafe.ai/v1\"; // note"),
        "let u = \"https://api.typesafe.ai/v1\"; "
    );

    // 定義位置可包含端點常數；其他檔案不可重複寫 host 字面量。
    let endpoint_definition = [file(
        ENDPOINT_HOST_FILE,
        "pub const JEV_ENDPOINT_HOST: &str = \"api.typesafe.ai\";\n",
    )];
    assert!(!check_provider_registration(&endpoint_definition)
        .iter()
        .any(|v| v.contains("endpoint host")));
    let duplicated_endpoint = [file(
        "crates/thala-daemon/src/cli_m5/egress.rs",
        "const HOST: &str = \"api.typesafe.ai\";\n",
    )];
    assert!(check_provider_registration(&duplicated_endpoint)
        .iter()
        .any(|v| v.contains("endpoint host")));
}
