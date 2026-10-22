//! R7: every thala-ctl subcommand prints exactly one verdict, on the first stdout line.
#![cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const DOCKER: &str = r#"#!/usr/bin/env python3
import os, sys
a = sys.argv[1:]
if a[0] == 'inspect':
    print('healthy')
elif a[0] == 'exec':
    mode = os.environ['INNER']
    if mode == 'refused':
        print('REFUSED release promote: daemon_protocol 不相容'); print('hint: see j8'); sys.exit(103)
    if mode == 'ok':
        print('OK promote accepted'); print('{"detail":1}'); sys.exit(100)
    if mode == 'degraded':
        print('OK inner sees degraded'); sys.exit(102)
    print('FAILED inner broke'); print('diagnostic-tail'); sys.exit(101)
else:
    sys.exit(1)
"#;

fn run(args: &[&str], inner: &str) -> std::process::Output {
    let root = tempfile::tempdir().unwrap();
    let docker = root.path().join("docker");
    fs::write(&docker, DOCKER).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let installer = root.path().join("bin");
    fs::create_dir(&installer).unwrap();
    let inst = installer.join("thala-installer");
    fs::write(
        &inst,
        "#!/bin/sh\necho 'REFUSED inner journal'\necho tail\nexit 3\n",
    )
    .unwrap();
    fs::set_permissions(&inst, fs::Permissions::from_mode(0o755)).unwrap();
    let ctl = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
    Command::new("bash")
        .arg(ctl)
        .args(args)
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.path().display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("HOME", root.path())
        .env("THALA_HOST_ROOT", root.path())
        .env("THALA_CONTAINER", "thala-runtime")
        .env("INNER", inner)
        .env_remove("THALA_HOST_ENV")
        .output()
        .unwrap()
}

fn assert_single_first_line_verdict(out: &std::process::Output, rc: i32, verdict: &str) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(out.status.code(), Some(rc), "{stdout}");
    let n = stdout
        .lines()
        .filter(|l| {
            ["OK ", "REFUSED ", "FAILED "]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .count();
    assert_eq!(n, 1, "{stdout}");
    assert!(
        stdout.lines().next().unwrap().starts_with(verdict),
        "{stdout}"
    );
    stdout
}

#[test]
fn s17c_9_j9_exec_release_promote_sync_refusal_has_one_first_line_verdict() {
    let out = run(&["exec", "release", "promote", "x"], "refused");
    let stdout = assert_single_first_line_verdict(&out, 3, "REFUSED ");
    assert!(
        stdout.contains("\n  REFUSED release promote: daemon_protocol 不相容"),
        "{stdout}"
    );
    assert!(stdout.contains("\n  hint: see j8"), "{stdout}");
}

#[test]
fn s17c_9_j9_exec_success_has_one_first_line_verdict() {
    let out = run(&["exec", "release", "promote", "x"], "ok");
    let stdout = assert_single_first_line_verdict(&out, 0, "OK ");
    assert!(stdout.contains("\n  OK promote accepted"), "{stdout}");
    assert!(stdout.contains("\n  {\"detail\":1}"), "{stdout}");
}

#[test]
fn s17c_9_j9_exec_failure_has_one_first_line_verdict() {
    let out = run(&["exec", "status", "--runtime"], "failed");
    let stdout = assert_single_first_line_verdict(&out, 4, "FAILED ");
    assert!(stdout.contains("\n  FAILED inner broke"), "{stdout}");
    assert!(stdout.contains("\n  diagnostic-tail"), "{stdout}");
}

#[test]
fn s17c_9_j9_health_and_replace_keep_one_first_line_verdict() {
    // health: inner exit 2 with an inner verdict-looking line.
    let out = run(&["health"], "degraded");
    assert_single_first_line_verdict(&out, 3, "REFUSED ");
    // replace: installer echoes its own REFUSED line.
    let out = run(&["replace", "run", "--legacy", "fixture"], "ok");
    assert_single_first_line_verdict(&out, 3, "REFUSED ");
}
