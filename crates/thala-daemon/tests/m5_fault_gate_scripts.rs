//! Host bash fixtures for M5 fault-gate scripts. Docker is a PATH stub.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_exec_root(args: &[&str]) -> (i32, String, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create bin dir");

    let docker = bin.join("docker");
    fs::write(
        &docker,
        r##"#!/usr/bin/env bash
printf '%s\n' "$@" >> "${DOCKER_ARGV_LOG:?}"
exit 100
"##,
    )
    .expect("write fake docker");
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).expect("chmod fake docker");

    let argv_log = dir.path().join("docker-argv.log");
    let repo = repo_root();
    let output = Command::new("bash")
        .arg("-c")
        .arg(
            r#"source "$THALA_TEST_REPO/scripts/container/thala-ctl.d/common.sh"
source "$THALA_TEST_REPO/scripts/container/thala-ctl.d/exec.sh"
thala_ctl_ops_stdin_required() { return 1; }
THALA_CONTAINER=thala-test
thala_ctl_exec_root "$@"
"#,
        )
        .arg("m5-fault-gate-test")
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_TEST_REPO", repo)
        .env("DOCKER_ARGV_LOG", &argv_log)
        .output()
        .expect("run exec-root fixture");

    (
        output.status.code().unwrap_or(99),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        fs::read_to_string(argv_log).unwrap_or_default(),
    )
}

#[test]
fn m5_aud11_gc_readback_fixed_argv_refuses_extra_params() {
    let (code, stdout, stderr, docker_argv) = run_exec_root(&["--help"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("m5 gc-readback"), "stdout={stdout}");
    assert!(
        docker_argv.is_empty(),
        "fake docker was called: {docker_argv:?}"
    );

    for args in [
        &["m5", "gc-readback", "--x"][..],
        &["m5", "gc-readback", "extra"][..],
        &["m5"][..],
        &["m5", "gc-readback", ""][..],
    ] {
        let (code, stdout, stderr, docker_argv) = run_exec_root(args);
        assert_eq!(code, 3, "args={args:?} stdout={stdout} stderr={stderr}");
        assert!(
            stdout.starts_with("REFUSED"),
            "args={args:?} stdout={stdout}"
        );
        assert!(
            docker_argv.is_empty(),
            "args={args:?} fake docker was called with {docker_argv:?}"
        );
    }

    let (code, stdout, stderr, docker_argv) = run_exec_root(&["m5", "gc-readback"]);
    assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
    let argv = docker_argv.lines().collect::<Vec<_>>();
    assert_eq!(
        &argv[argv.len().saturating_sub(2)..],
        &["m5", "gc-readback"]
    );
}
