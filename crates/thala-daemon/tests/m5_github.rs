use std::fs;
use std::path::{Path, PathBuf};

const FORBIDDEN_LITERALS: &[&str] = &[
    "POST",
    "PATCH",
    "PUT",
    "DELETE",
    "--method",
    "-X",
    "-f",
    "-F",
    "--field",
    "--raw-field",
    "--input",
    "push",
    "create",
    "merge",
];

fn forge_write_violations(source: &str) -> Vec<String> {
    let production = source
        .split("#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(source);
    let mut violations = Vec::new();

    for literal in FORBIDDEN_LITERALS {
        let quoted = format!("\"{literal}\"");
        if production.contains(&quoted) {
            violations.push(format!("forbidden forge write literal {quoted}"));
        }
    }

    if let Some(body) = function_body(production, "fn command_for(") {
        for argument in string_arguments(body, ".arg(") {
            if !["api", "--include", "-H"].contains(&argument.as_str()) {
                violations.push(format!(
                    "command_for has disallowed string argument {argument:?}"
                ));
            }
        }
        for literal in format_literals(body) {
            if !literal.starts_with("If-None-Match:") {
                violations.push(format!("command_for formats disallowed header {literal:?}"));
            }
        }
    }

    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (relative_path, contents) in rust_sources(&source_root) {
        if relative_path == Path::new("github.rs") {
            continue;
        }
        if has_gh_command(&contents) {
            violations.push(format!(
                "{} starts gh outside the forge module",
                relative_path.display()
            ));
        }
    }

    violations
}

fn function_body<'a>(source: &'a str, signature: &str) -> Option<&'a str> {
    let start = source.find(signature)?;
    let open = source[start..].find('{')? + start;
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut index = open + 1;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"//") {
            index = bytes[index..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |offset| index + offset + 1);
            continue;
        }
        if bytes[index..].starts_with(b"/*") {
            index = skip_block_comment(bytes, index);
            continue;
        }
        if bytes[index] == b'"' {
            index = skip_quoted_string(bytes, index);
            continue;
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&source[open + 1..index]);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn skip_quoted_string(bytes: &[u8], quote: usize) -> usize {
    let mut index = quote + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut depth = 1usize;
    let mut index = start + 2;
    while index < bytes.len() && depth > 0 {
        if bytes[index..].starts_with(b"/*") {
            depth += 1;
            index += 2;
        } else if bytes[index..].starts_with(b"*/") {
            depth -= 1;
            index += 2;
        } else {
            index += 1;
        }
    }
    index
}

fn string_arguments(body: &str, call: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut arguments = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = body[cursor..].find(call) {
        cursor += offset + call.len();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            continue;
        }
        let end = skip_quoted_string(bytes, cursor);
        if end <= cursor + 1 {
            continue;
        }
        arguments.push(body[cursor + 1..end - 1].to_owned());
        cursor = end;
    }
    arguments
}

fn format_literals(body: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = body[cursor..].find("format!") {
        cursor += offset + "format!".len();
        let Some(open) = body[cursor..].find('(').map(|offset| cursor + offset + 1) else {
            continue;
        };
        let Some((literal, end)) = first_string_literal(&body[open..]) else {
            literals.push(String::new());
            continue;
        };
        literals.push(literal);
        cursor = open + end;
    }
    literals
}

fn first_string_literal(source: &str) -> Option<(String, usize)> {
    let leading = source.len() - source.trim_start().len();
    let bytes = source.as_bytes();
    let quote = leading;
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let end = skip_quoted_string(bytes, quote);
    (end > quote + 1).then(|| (source[quote + 1..end - 1].to_owned(), end))
}

fn has_gh_command(source: &str) -> bool {
    source.contains("Command::new(\"gh\")")
}

fn rust_sources(root: &Path) -> Vec<(PathBuf, String)> {
    fn collect(root: &Path, directory: &Path, sources: &mut Vec<(PathBuf, String)>) {
        for entry in fs::read_dir(directory).expect("read daemon source directory") {
            let path = entry.expect("read daemon source entry").path();
            if path.is_dir() {
                collect(root, &path, sources);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let relative = path
                    .strip_prefix(root)
                    .expect("Rust source must be below daemon source root")
                    .to_path_buf();
                let contents = fs::read_to_string(&path).expect("read daemon Rust source");
                sources.push((relative, contents));
            }
        }
    }

    let mut sources = Vec::new();
    collect(root, root, &mut sources);
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    sources
}

#[test]
fn s8_forge_never_attempts_write_endpoints_lint() {
    let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/github.rs"))
        .expect("read forge source");
    assert!(
        forge_write_violations(&source).is_empty(),
        "forge source contains write violations: {:#?}",
        forge_write_violations(&source)
    );

    let method_override = r#"
        fn command_for() {
            command.arg("api").arg("--method").arg("POST");
        }
    "#;
    assert!(
        forge_write_violations(method_override)
            .iter()
            .any(|violation| violation.contains("--method") && violation.contains("command_for")),
        "lint missed a write method override"
    );

    let gh_write_command = r#"Command::new("gh").arg("pr").arg("create")"#;
    assert!(
        !forge_write_violations(gh_write_command).is_empty(),
        "lint missed a gh write command"
    );
}
