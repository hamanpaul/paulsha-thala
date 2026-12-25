//! 直接部署的 PATH 必須讓 daemon 以 resolve_harness_executables 找到 harness 指令，
//! 且 user unit、thala-ctl 的 direct_env 與預設設定產生器的目錄順序一致。
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const ORDER: [&str; 4] = ["harness/bin", "node/bin", "rust/cargo/bin", "thala/bin"];
const SYSTEM: &str = "/usr/local/bin:/usr/bin:/bin";

fn repo(path: &str) -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path),
    )
    .unwrap()
}

/// 取出含 `PATH=` 的那一行中、以 `prefix_token` 為前綴的 PATH 值，並把前綴換成 `root`。
fn path_value(source: &str, marker: &str, prefix_token: &str, root: &str) -> String {
    let line = source
        .lines()
        .find(|line| line.contains(marker))
        .unwrap_or_else(|| panic!("找不到 {marker}"));
    let start = line.find(marker).unwrap() + marker.len();
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == ',')
        .unwrap_or(rest.len());
    rest[..end].replace(prefix_token, root)
}

fn expected(root: &str) -> String {
    let dirs: Vec<String> = ORDER.iter().map(|d| format!("{root}/{d}")).collect();
    format!("{}:{SYSTEM}", dirs.join(":"))
}

#[test]
fn unit_direct_env_and_generator_share_path_order() {
    let root = "/r";
    let want = expected(root);
    let unit = repo("scripts/direct/user-unit.py");
    assert_eq!(
        path_value(&unit, "Environment=PATH=", "{prefix}", root),
        want
    );
    let ctl = repo("scripts/container/thala-ctl.d/common.sh");
    assert_eq!(
        path_value(&ctl, "\"PATH=", "$THALA_DIRECT_RUNTIMES/current", root),
        want
    );
    let generator = repo("docker/generate-default-config.py");
    assert_eq!(
        path_value(&generator, "\"PATH\": f\"", "{prog}", root),
        want
    );
}

#[test]
fn unit_path_resolves_codex_and_claude_in_synthetic_runtime() {
    use thala_domain::agent::HarnessKind;
    let temp = tempfile::tempdir().unwrap();
    let current = temp.path().join("runtimes/current");
    let bin = current.join("harness/bin");
    fs::create_dir_all(&bin).unwrap();
    for name in ["codex", "claude"] {
        let file = bin.join(name);
        fs::write(&file, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let unit = repo("scripts/direct/user-unit.py");
    let path = path_value(
        &unit,
        "Environment=PATH=",
        "{prefix}",
        current.to_str().unwrap(),
    );
    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .unwrap();
    let environment = BTreeMap::from([("PATH".to_owned(), path)]);
    let found = thala_daemon::config::resolve_harness_executables(&tables, &environment).unwrap();
    assert_eq!(
        found[&HarnessKind::Codex],
        bin.join("codex").canonicalize().unwrap().to_string_lossy()
    );
    assert_eq!(
        found[&HarnessKind::Claude],
        bin.join("claude").canonicalize().unwrap().to_string_lossy()
    );
}
