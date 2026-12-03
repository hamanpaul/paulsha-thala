use std::fs;
use std::path::{Path, PathBuf};

fn rust_sources(directory: &Path, output: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            if !path
                .components()
                .any(|component| component.as_os_str() == "tests")
            {
                rust_sources(&path, output)?;
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            output.push(path);
        }
    }
    Ok(())
}

fn next_cfg_test_attribute(source: &str, cursor: usize) -> Option<usize> {
    [
        "#[cfg(test)]",
        "#[cfg(all(test,",
        "#[cfg(any(test, feature = \"test-support\"))]",
    ]
    .iter()
    .filter_map(|marker| source[cursor..].find(marker).map(|offset| cursor + offset))
    .min()
}

fn matching_brace(source: &str, opening: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = opening;
    let mut depth = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor..].starts_with(b"//") {
            cursor = bytes[cursor..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| cursor + offset + 1);
            continue;
        }
        if bytes[cursor..].starts_with(b"/*") {
            let mut comments = 1usize;
            cursor += 2;
            while cursor < bytes.len() && comments > 0 {
                if bytes[cursor..].starts_with(b"/*") {
                    comments += 1;
                    cursor += 2;
                } else if bytes[cursor..].starts_with(b"*/") {
                    comments -= 1;
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            continue;
        }

        let raw_prefix = if bytes[cursor..].starts_with(b"br") {
            Some(cursor + 1)
        } else if bytes[cursor..].starts_with(b"r") {
            Some(cursor)
        } else {
            None
        };
        if let Some(r) = raw_prefix {
            let mut quote = r + 1;
            while quote < bytes.len() && bytes[quote] == b'#' {
                quote += 1;
            }
            if quote < bytes.len() && bytes[quote] == b'"' {
                let hashes = quote - r - 1;
                let mut end = quote + 1;
                while end < bytes.len() {
                    if bytes[end] == b'"'
                        && bytes.get(end + 1..end + 1 + hashes) == Some(&bytes[r + 1..quote])
                    {
                        cursor = end + 1 + hashes;
                        break;
                    }
                    end += 1;
                }
                if end >= bytes.len() {
                    return None;
                }
                continue;
            }
        }

        if bytes[cursor] == b'"' {
            cursor += 1;
            while cursor < bytes.len() {
                if bytes[cursor] == b'\\' {
                    cursor = (cursor + 2).min(bytes.len());
                } else if bytes[cursor] == b'"' {
                    cursor += 1;
                    break;
                } else {
                    cursor += 1;
                }
            }
            continue;
        }
        if bytes[cursor] == b'\'' {
            let after_quote = cursor + 1;
            let char_end = if bytes.get(after_quote) == Some(&b'\\') {
                (after_quote + 2..bytes.len().min(after_quote + 16))
                    .find(|index| bytes[*index] == b'\'')
            } else {
                std::str::from_utf8(&bytes[after_quote..])
                    .ok()
                    .and_then(|tail| tail.chars().next())
                    .map(|character| after_quote + character.len_utf8())
                    .filter(|end| bytes.get(*end) == Some(&b'\''))
            };
            if let Some(end) = char_end {
                cursor = end + 1;
                continue;
            }
        }

        match bytes[cursor] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(cursor + 1);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn skip_cfg_test_item(source: &str, mut cursor: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    let rest = &source[cursor..];
    let opening = rest.find('{');
    let semicolon = rest.find(';');
    match (opening, semicolon) {
        (Some(opening), Some(semicolon)) if semicolon < opening => Some(cursor + semicolon + 1),
        (Some(opening), _) => matching_brace(source, cursor + opening),
        (None, Some(semicolon)) => Some(cursor + semicolon + 1),
        (None, None) => None,
    }
}

fn production_source(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0usize;
    while let Some(attribute) = next_cfg_test_attribute(source, cursor) {
        output.push_str(&source[cursor..attribute]);
        let close = source[attribute..]
            .find(']')
            .map(|offset| attribute + offset + 1);
        let Some(item_start) = close else {
            output.push_str(&source[attribute..]);
            return output;
        };
        let Some(item_end) = skip_cfg_test_item(source, item_start) else {
            output.push_str(&source[attribute..]);
            return output;
        };
        cursor = item_end;
    }
    output.push_str(&source[cursor..]);
    output
}

fn has_forbidden_open(source: &str) -> bool {
    let source = production_source(source);
    source.contains("open_path(")
        || source.contains("Connection::open(")
        || source.contains("Connection::open_with_flags(")
        // M5 §4.13 同步清單 2c（F-MUT8）：可寫開檔一律經 connection.rs（install_mutation_attest）。
        || source.contains("Connection::open_in_memory(")
        || source.contains("Connection::open_in_memory_with_flags(")
        || source.contains("Connection::open_with_flags_and_vfs(")
}

#[test]
fn m5_mut8_lint_rejects_in_memory_and_vfs_open_patterns() {
    for source in [
        "fn production() { let connection = rusqlite::Connection::open_in_memory(); }",
        "fn production() { rusqlite::Connection::open_in_memory_with_flags(flags); }",
        "fn production() { rusqlite::Connection::open_with_flags_and_vfs(path, flags, \"unix\"); }",
    ] {
        assert!(has_forbidden_open(source), "{source}");
    }
    let test_only =
        "#[cfg(test)] mod tests { fn helper() { rusqlite::Connection::open_in_memory(); } }";
    assert!(!has_forbidden_open(test_only));
}

#[test]
fn cfg_test_item_does_not_hide_later_production_open() {
    let source =
        "#[cfg(test)] mod tests {} fn production() { rusqlite::Connection::open(\"state.db\"); }";
    assert!(has_forbidden_open(source));
}

#[test]
fn cfg_test_item_open_is_excluded_without_truncating_following_source() {
    let source =
        "#[cfg(test)] mod tests { fn helper() { open_path(\"fixture.db\"); } } fn production() {}";
    assert!(!has_forbidden_open(source));
}

#[test]
fn cfg_any_test_and_platform_does_not_hide_platform_production_open() {
    let source =
        "#[cfg(any(test, unix))] fn production() { rusqlite::Connection::open(\"state.db\"); }";
    assert!(has_forbidden_open(source));
}

#[test]
fn cfg_any_test_and_test_support_excludes_test_support_item() {
    let source =
        "#[cfg(any(test, feature = \"test-support\"))] fn helper() { open_path(\"fixture.db\"); }";
    assert!(!has_forbidden_open(source));
}

#[test]
fn daemon_never_calls_open_path_in_container_paths() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut sources = Vec::new();
    rust_sources(&repository.join("crates"), &mut sources).expect("scan Rust sources");

    let violations = sources
        .iter()
        .filter(|path| !path.ends_with("crates/thala-store/src/connection.rs"))
        .filter_map(|path| {
            let source = fs::read_to_string(path).ok()?;
            has_forbidden_open(&source).then(|| path.display().to_string())
        })
        .collect::<Vec<_>>();
    assert!(
        violations.is_empty(),
        "production Rust sources bypass the checked store entry points: {violations:?}"
    );

    let counterexamples = tempfile::tempdir().expect("counterexample tempdir");
    let open_path_example = counterexamples.path().join("open_path.rs");
    fs::write(
        &open_path_example,
        "fn unsafe_open(path: &Path) { open_path(path); }",
    )
    .expect("write open_path counterexample");
    let direct_open_example = counterexamples.path().join("direct_open.rs");
    fs::write(
        &direct_open_example,
        "fn unsafe_open(path: &Path) { rusqlite::Connection::open(path); }",
    )
    .expect("write direct Connection::open counterexample");
    assert!(has_forbidden_open(
        &fs::read_to_string(open_path_example).expect("read open_path counterexample")
    ));
    assert!(has_forbidden_open(
        &fs::read_to_string(direct_open_example).expect("read direct-open counterexample")
    ));
}
