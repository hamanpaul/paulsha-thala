use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn daemon_source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_sources() -> Vec<(String, String)> {
    fn collect(
        root: &Path,
        directory: &Path,
        sources: &mut Vec<(String, String)>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                collect(root, &path, sources)?;
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let label = path
                    .strip_prefix(root)
                    .expect("source must be below daemon src")
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                let text = fs::read_to_string(&path).expect("read daemon source");
                sources.push((label, text));
            }
        }
        Ok(())
    }

    let root = daemon_source_root();
    let mut sources = Vec::new();
    collect(&root, &root, &mut sources).expect("walk daemon sources");
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    sources
}

fn skip_quoted(chars: &[char], quote_at: usize) -> usize {
    let mut index = quote_at + 1;
    while index < chars.len() {
        match chars[index] {
            '\\' => index = (index + 2).min(chars.len()),
            '"' => return index + 1,
            _ => index += 1,
        }
    }
    chars.len()
}

fn raw_string_quote(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let raw_at = match chars.get(start..start + 2) {
        Some(['b' | 'c', 'r']) => start + 1,
        _ if chars.get(start) == Some(&'r') => start,
        _ => return None,
    };
    let mut quote_at = raw_at + 1;
    while chars.get(quote_at) == Some(&'#') {
        quote_at += 1;
    }
    (chars.get(quote_at) == Some(&'"')).then_some((quote_at, quote_at - raw_at - 1))
}

fn skip_raw_string(chars: &[char], quote_at: usize, hashes: usize) -> usize {
    let mut index = quote_at + 1;
    while index < chars.len() {
        if chars[index] == '"'
            && chars
                .get(index + 1..index + 1 + hashes)
                .is_some_and(|closing| closing.iter().all(|character| *character == '#'))
        {
            return index + 1 + hashes;
        }
        index += 1;
    }
    chars.len()
}

fn skip_char_literal(chars: &[char], start: usize) -> Option<usize> {
    if chars.get(start) != Some(&'\'') {
        return None;
    }
    let mut cursor = start + 1;
    if chars.get(cursor) == Some(&'\\') {
        cursor += 1;
        match chars.get(cursor) {
            Some('u') if chars.get(cursor + 1) == Some(&'{') => {
                cursor += 2;
                while cursor < chars.len() && chars[cursor] != '}' && chars[cursor] != '\n' {
                    cursor += 1;
                }
                if chars.get(cursor) != Some(&'}') {
                    return None;
                }
                cursor += 1;
            }
            Some('x') => cursor = cursor.saturating_add(3),
            Some(_) => cursor += 1,
            None => return None,
        }
    } else {
        if chars
            .get(cursor)
            .map_or(true, |character| *character == '\n' || *character == '\'')
        {
            return None;
        }
        cursor += 1;
    }
    (chars.get(cursor) == Some(&'\'')).then_some(cursor + 1)
}

/// Tokenize the Rust syntax needed by these lints while discarding comments and literals.
/// Keeping punctuation and identifiers is enough to recognize attributes, imports, and calls.
fn rust_tokens(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index].is_whitespace() {
            index += 1;
            continue;
        }
        if chars.get(index..index + 2) == Some(&['/', '/']) {
            index += 2;
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if chars.get(index..index + 2) == Some(&['/', '*']) {
            index += 2;
            let mut depth = 1usize;
            while index < chars.len() && depth > 0 {
                if chars.get(index..index + 2) == Some(&['/', '*']) {
                    depth += 1;
                    index += 2;
                } else if chars.get(index..index + 2) == Some(&['*', '/']) {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            continue;
        }
        if let Some((quote_at, hashes)) = raw_string_quote(&chars, index) {
            index = skip_raw_string(&chars, quote_at, hashes);
            continue;
        }
        if chars[index] == '"' {
            index = skip_quoted(&chars, index);
            continue;
        }
        if let Some(end) = skip_char_literal(&chars, index) {
            index = end;
            continue;
        }
        if chars.get(index..index + 2) == Some(&['r', '#'])
            && chars
                .get(index + 2)
                .is_some_and(|character| character.is_ascii_alphabetic() || *character == '_')
        {
            let start = index;
            index += 2;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            tokens.push(chars[start..index].iter().collect());
            continue;
        }
        if chars[index].is_ascii_alphabetic() || chars[index] == '_' {
            let start = index;
            index += 1;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            tokens.push(chars[start..index].iter().collect());
            continue;
        }
        if chars.get(index..index + 2) == Some(&[':', ':']) {
            tokens.push("::".to_owned());
            index += 2;
            continue;
        }
        tokens.push(chars[index].to_string());
        index += 1;
    }
    tokens
}

fn is_platform_source(path: &str) -> bool {
    let Some(file_name) = path.strip_prefix("platform/") else {
        return false;
    };
    !file_name.contains('/')
        && file_name.ends_with(".rs")
        && (file_name.starts_with("unix") || file_name.starts_with("windows"))
}

/// 編排者 WP14-0 裁決 9：金鑰 `write_volatile` 歸零只放這一檔，並在模組層允許 unsafe。
fn is_judgment_key_hardening(path: &str) -> bool {
    path == "judgment_provider/hardening.rs"
}

fn scan_unsafe_violations(sources: &[(&str, &str)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(path, source)| {
            let tokens = rust_tokens(source);
            let contains_unsafe = tokens.iter().any(|token| token == "unsafe");
            let allows_unsafe = allow_list_contains(&tokens, "unsafe_code");
            (contains_unsafe || allows_unsafe)
                && !is_platform_source(path)
                && !is_judgment_key_hardening(path)
        })
        .map(|(path, _)| format!("{path}: unsafe code or allow(unsafe_code) outside platform"))
        .collect()
}

fn allow_list_contains(tokens: &[String], lint: &str) -> bool {
    for index in 0..tokens.len().saturating_sub(1) {
        if tokens[index] != "allow" || tokens[index + 1] != "(" {
            continue;
        }
        let mut depth = 1usize;
        let mut cursor = index + 2;
        while cursor < tokens.len() && depth > 0 {
            match tokens[cursor].as_str() {
                "(" => depth += 1,
                ")" => depth -= 1,
                token if token == lint => return true,
                _ => {}
            }
            cursor += 1;
        }
    }
    false
}

fn scan_daemon_unsafe_sources() -> Vec<String> {
    let sources = rust_sources();
    let borrowed: Vec<_> = sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    scan_unsafe_violations(&borrowed)
}

const ENV_READ_FUNCTIONS: &[&str] = &[
    "args",
    "args_os",
    "current_dir",
    "current_exe",
    "home_dir",
    "temp_dir",
    "var",
    "var_os",
    "vars",
    "vars_os",
];

#[derive(Default)]
struct EnvImports {
    std_modules: HashSet<String>,
    env_modules: HashSet<String>,
    read_functions: HashSet<String>,
    imports_all: bool,
}

fn register_env_import(path: &[String], alias: Option<String>, imports: &mut EnvImports) {
    let Some(last) = path.last() else {
        return;
    };
    let binding = alias.unwrap_or_else(|| last.clone());
    match path {
        [std] if std == "std" => {
            imports.std_modules.insert(binding);
        }
        [std, env] if std == "std" && env == "env" => {
            imports.env_modules.insert(binding);
        }
        [std, env, function] if std == "std" && env == "env" => {
            if function == "*" {
                imports.imports_all = true;
            } else if ENV_READ_FUNCTIONS.contains(&function.as_str()) {
                imports.read_functions.insert(binding);
            }
        }
        _ => {}
    }
}

fn parse_use_tree(
    tokens: &[String],
    cursor: &mut usize,
    end: usize,
    prefix: &[String],
    imports: &mut EnvImports,
) {
    let mut path = prefix.to_vec();
    let mut imported_self = false;
    if tokens.get(*cursor).is_some_and(|token| token == "::") {
        *cursor += 1;
    }
    while let Some(token) = tokens.get(*cursor) {
        if token == "::" {
            *cursor += 1;
            if tokens.get(*cursor).is_some_and(|next| next == "{") {
                parse_use_group(tokens, cursor, end, &path, imports);
                return;
            }
            continue;
        }
        if token == "{" {
            parse_use_group(tokens, cursor, end, &path, imports);
            return;
        }
        if token == "self" {
            imported_self = true;
        } else if token == "*" {
            path.push(token.clone());
        } else if token == "as" || token == "," || token == ";" || token == "}" {
            break;
        } else {
            path.push(token.clone());
        }
        *cursor += 1;
        if tokens.get(*cursor).map_or(true, |next| next != "::") {
            break;
        }
    }

    let resolved = if imported_self { prefix } else { &path };
    let alias = if tokens.get(*cursor).is_some_and(|token| token == "as") {
        *cursor += 1;
        let alias = tokens.get(*cursor).cloned();
        *cursor += usize::from(alias.is_some());
        alias
    } else {
        None
    };
    register_env_import(resolved, alias, imports);
}

fn parse_use_group(
    tokens: &[String],
    cursor: &mut usize,
    end: usize,
    prefix: &[String],
    imports: &mut EnvImports,
) {
    if tokens.get(*cursor).is_some_and(|token| token == "::") {
        *cursor += 1;
    }
    if !tokens.get(*cursor).is_some_and(|token| token == "{") {
        return;
    }
    *cursor += 1;
    while *cursor < end && tokens.get(*cursor).is_some_and(|token| token != "}") {
        parse_use_tree(tokens, cursor, end, prefix, imports);
        if !tokens.get(*cursor).is_some_and(|token| token == "}") {
            *cursor += 1;
        }
    }
    if tokens.get(*cursor).is_some_and(|token| token == "}") {
        *cursor += 1;
    }
}

fn collect_env_imports(tokens: &[String]) -> EnvImports {
    let mut imports = EnvImports::default();
    let mut cursor = 0;
    while cursor < tokens.len() {
        if tokens[cursor] != "use" {
            cursor += 1;
            continue;
        }
        let start = cursor + 1;
        let mut end = start;
        let mut depth = 0usize;
        while end < tokens.len() {
            match tokens[end].as_str() {
                "{" => depth += 1,
                "}" => depth = depth.saturating_sub(1),
                ";" if depth == 0 => break,
                _ => {}
            }
            end += 1;
        }
        let mut tree_cursor = start;
        parse_use_tree(tokens, &mut tree_cursor, end, &[], &mut imports);
        cursor = end.saturating_add(1);
    }
    imports
}

fn path_at(tokens: &[String], start: usize) -> (Vec<String>, usize) {
    let mut cursor = start;
    if tokens.get(cursor).is_some_and(|token| token == "::") {
        cursor += 1;
    }
    let mut path = Vec::new();
    if tokens.get(cursor).is_some_and(|token| {
        token.starts_with(|character: char| character.is_ascii_alphabetic() || character == '_')
    }) {
        path.push(tokens[cursor].clone());
        cursor += 1;
    } else {
        return (path, cursor);
    }
    while tokens.get(cursor).is_some_and(|token| token == "::")
        && tokens.get(cursor + 1).is_some_and(|token| {
            token.starts_with(|character: char| character.is_ascii_alphabetic() || character == '_')
        })
    {
        path.push(tokens[cursor + 1].clone());
        cursor += 2;
    }
    (path, cursor)
}

fn has_environment_read(source: &str) -> bool {
    let tokens = rust_tokens(source);
    let imports = collect_env_imports(&tokens);
    for start in 0..tokens.len() {
        if tokens[start] == "use" {
            continue;
        }
        let (path, end) = path_at(&tokens, start);
        if path.is_empty() || tokens.get(end).map_or(true, |token| token != "(") {
            continue;
        }
        let is_read = match path.as_slice() {
            [root, env, function] if root == "std" && env == "env" => {
                ENV_READ_FUNCTIONS.contains(&function.as_str())
            }
            [root, env, function] if imports.std_modules.contains(root) && env == "env" => {
                ENV_READ_FUNCTIONS.contains(&function.as_str())
            }
            [module, function] if imports.env_modules.contains(module) => {
                ENV_READ_FUNCTIONS.contains(&function.as_str())
            }
            [function] => {
                imports.read_functions.contains(function)
                    || (imports.imports_all && ENV_READ_FUNCTIONS.contains(&function.as_str()))
            }
            _ => false,
        };
        if is_read {
            return true;
        }
    }
    false
}

fn is_bin_main(path: &str) -> bool {
    let Some(file_name) = path.strip_prefix("bin/") else {
        return false;
    };
    !file_name.contains('/') && file_name.ends_with(".rs")
}

fn scan_env_violations(sources: &[(&str, &str)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(path, source)| has_environment_read(source) && !is_bin_main(path))
        .map(|(path, _)| format!("{path}: environment read outside bin main"))
        .collect()
}

fn scan_daemon_env_sources() -> Vec<String> {
    let sources = rust_sources();
    let borrowed: Vec<_> = sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    scan_env_violations(&borrowed)
}

#[test]
fn unsafe_only_in_platform_modules() {
    let outside_platform = scan_unsafe_violations(&[
        ("config.rs", "pub unsafe fn invalid() {}"),
        ("agents/codex.rs", "#![allow(unsafe_code)]"),
        (
            "config.rs",
            "#[allow(dead_code, unsafe_code)]\nfn invalid() {}",
        ),
        (
            "config.rs",
            "let _ = (\"//\", unsafe { std::ptr::read(&0) });",
        ),
        (
            "config.rs",
            "fn with_lifetime<'a>(value: &'a u8) { unsafe { std::ptr::read(value); } }",
        ),
    ]);
    assert_eq!(
        outside_platform.len(),
        5,
        "反例必須攔下非平台 unsafe 與完整 allow 清單中的 unsafe_code"
    );

    let legal_text = scan_unsafe_violations(&[
        (
            "config.rs",
            "const NOTE: &str = \"unsafe { // not Rust code }\";\nlet _ = r#\"unsafe // text\"#;",
        ),
        (
            "agents/codex.rs",
            "/* unsafe { nested /* unsafe */ comment } */\nfn safe() { let r#unsafe = 1; }",
        ),
    ]);
    assert!(
        legal_text.is_empty(),
        "字串與區塊註解中的 unsafe 不應誤報: {legal_text:?}"
    );

    let allowed_platform = scan_unsafe_violations(&[
        (
            "platform/unix.rs",
            "#![allow(dead_code, unsafe_code)]\npub unsafe fn platform_call() {}",
        ),
        ("platform/windows_job.rs", "unsafe fn windows_call() {}"),
    ]);
    assert!(
        allowed_platform.is_empty(),
        "平台檔可承載 unsafe: {allowed_platform:?}"
    );

    let judgment_hardening = scan_unsafe_violations(&[(
        "judgment_provider/hardening.rs",
        "#![allow(unsafe_code)]\nfn zero(byte: &mut u8) { unsafe { std::ptr::write_volatile(byte, 0); } }",
    )]);
    assert!(
        judgment_hardening.is_empty(),
        "裁決 9 的歸零檔可承載 unsafe: {judgment_hardening:?}"
    );
    let judgment_sibling =
        scan_unsafe_violations(&[("judgment_provider/key.rs", "#![allow(unsafe_code)]")]);
    assert_eq!(
        judgment_sibling,
        vec!["judgment_provider/key.rs: unsafe code or allow(unsafe_code) outside platform"],
        "歸零豁免不得擴大到同目錄其他檔"
    );

    let violations = scan_daemon_unsafe_sources();
    assert!(violations.is_empty(), "daemon unsafe lint: {violations:#?}");
}

#[test]
fn daemon_reads_env_only_in_bin_main() {
    let outside_bin = scan_env_violations(&[
        ("config.rs", "let _ = std::env::var(\"HOME\");"),
        (
            "agents/codex.rs",
            "use std::env as e;\nlet _ = e::var_os(\"HOME\");",
        ),
        (
            "discovery.rs",
            "use std::env::{var as read_var, vars_os};\nlet _ = read_var(\"HOME\");\nlet _ = vars_os();",
        ),
        (
            "skills.rs",
            "let _ = std\n    :: env\n    :: home_dir();\nlet _ = std::env::temp_dir();",
        ),
        (
            "config.rs",
            "use std::{env::{var_os}};\nlet _ = var_os(\"HOME\");",
        ),
    ]);
    assert_eq!(
        outside_bin.len(),
        5,
        "反例必須攔下直接讀取、別名、群組匯入、跨行路徑、home_dir 與 temp_dir"
    );

    let non_reads = scan_env_violations(&[(
        "config.rs",
        "let _ = \"std::env::var(\\\"HOME\\\")\";\n/* std::env::home_dir() */",
    )]);
    assert!(non_reads.is_empty(), "註解或字串不應誤報: {non_reads:?}");

    let in_bin = scan_env_violations(&[
        (
            "bin/thala-daemon.rs",
            "use std::env as e; let _ = e::var(\"PATH\");",
        ),
        (
            "bin/thala.rs",
            "use std::env::{var_os, vars}; let _ = var_os(\"HOME\"); let _ = vars();",
        ),
        (
            "bin/thala-core.rs",
            "let _ = std\n :: env :: temp_dir(); let _ = std::env::home_dir();",
        ),
    ]);
    assert!(in_bin.is_empty(), "bin main 可讀取環境變數: {in_bin:?}");

    let violations = scan_daemon_env_sources();
    assert!(violations.is_empty(), "daemon env lint: {violations:#?}");
}
