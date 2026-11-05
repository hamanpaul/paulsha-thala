//! F-JPX4 lint 守護（規格 §10.5 第 5 點、§10.6 第 5 點、§12.2）：
//! 原始碼掃描 `jev.rs`，保證 curl argv、環境與 stdin 寫入強制走 CONNECT 代理，
//! 且禁止繞過或變更連線目標的旗標。

use std::collections::BTreeSet;
use std::path::Path;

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
