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

fn without_line_comments(source: &str) -> String {
    source
        .lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n")
}

fn contains_word(source: &str, word: &str) -> bool {
    source.match_indices(word).any(|(start, found)| {
        let end = start + found.len();
        let is_identifier = |character: Option<char>| {
            character.is_some_and(|value| value.is_ascii_alphanumeric() || value == '_')
        };
        !is_identifier(source[..start].chars().next_back())
            && !is_identifier(source[end..].chars().next())
    })
}

fn is_platform_source(path: &str) -> bool {
    let Some(file_name) = path.strip_prefix("platform/") else {
        return false;
    };
    !file_name.contains('/')
        && file_name.ends_with(".rs")
        && (file_name.starts_with("unix") || file_name.starts_with("windows"))
}

fn scan_unsafe_violations(sources: &[(&str, &str)]) -> Vec<String> {
    sources
        .iter()
        .filter(|(path, source)| {
            let code = without_line_comments(source);
            let compact: String = code
                .chars()
                .filter(|character| !character.is_whitespace())
                .collect();
            let contains_unsafe = contains_word(&code, "unsafe");
            let allows_unsafe = compact.contains("allow(unsafe_code)");
            (contains_unsafe || allows_unsafe) && !is_platform_source(path)
        })
        .map(|(path, _)| format!("{path}: unsafe code or allow(unsafe_code) outside platform"))
        .collect()
}

fn scan_daemon_unsafe_sources() -> Vec<String> {
    let sources = rust_sources();
    let borrowed: Vec<_> = sources
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    scan_unsafe_violations(&borrowed)
}

fn has_environment_read(source: &str) -> bool {
    let code = without_line_comments(source);
    ["std::env::var", "std::env::vars", "env::var", "env::vars"]
        .iter()
        .any(|needle| code.contains(needle))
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
    ]);
    assert_eq!(
        outside_platform.len(),
        2,
        "反例必須攔下非平台 unsafe 與 allow"
    );

    let allowed_platform = scan_unsafe_violations(&[
        (
            "platform/unix.rs",
            "#![allow(unsafe_code)]\npub unsafe fn platform_call() {}",
        ),
        ("platform/windows_job.rs", "unsafe fn windows_call() {}"),
    ]);
    assert!(
        allowed_platform.is_empty(),
        "平台檔可承載 unsafe: {allowed_platform:?}"
    );

    let violations = scan_daemon_unsafe_sources();
    assert!(violations.is_empty(), "daemon unsafe lint: {violations:#?}");
}

#[test]
fn daemon_reads_env_only_in_bin_main() {
    let outside_bin = scan_env_violations(&[
        ("config.rs", "let _ = std::env::var(\"HOME\");"),
        ("agents/codex.rs", "for _ in env::vars() {}"),
    ]);
    assert_eq!(outside_bin.len(), 2, "反例必須攔下 lib 中直接讀取環境變數");

    let in_bin = scan_env_violations(&[("bin/thala-daemon.rs", "let _ = std::env::vars();")]);
    assert!(in_bin.is_empty(), "bin main 可讀取環境變數: {in_bin:?}");

    let violations = scan_daemon_env_sources();
    assert!(violations.is_empty(), "daemon env lint: {violations:#?}");
}
