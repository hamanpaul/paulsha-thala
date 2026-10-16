#![cfg(unix)]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
#[test]
fn c9_replace_preserves_arguments_and_reports_refusal_first() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("bin")).unwrap();
    let exe = dir.path().join("bin/thala-installer");
    fs::write(&exe,"#!/bin/sh\nprintf '[1/17] AcquireLock Stopped(LockHeld)\\n'\nprintf '%s\\n' \"$@\"\nexit 3\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let output = Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl.d/replace.sh"
        ))
        .args([
            "--legacy",
            "fixture",
            "--legacy-root",
            "a path with spaces",
            "--dry-run",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("THALA_HOST_ROOT", dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.lines().next().unwrap().starts_with("REFUSED"));
    assert!(
        text.contains("\nrun\n--legacy\nfixture\n--legacy-root\na path with spaces\n--dry-run\n")
    );
}
