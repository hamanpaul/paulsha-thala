#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn image_contract_regressions_and_daemon_build_info() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let home = tempfile::tempdir().unwrap();
    let output = Command::new("python3")
        .arg("-I")
        .arg(root.join("docker/tests/image_contract_regressions.py"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("Ran 8 tests"), "{stderr}");

    let info = Command::new(env!("CARGO_BIN_EXE_thala-daemon"))
        .arg("--build-info")
        .output()
        .unwrap();
    assert!(info.status.success());
    let labels = Command::new("python3")
        .arg("-I")
        .arg(root.join("scripts/container/thala-ctl.d/image-contract.py"))
        .arg("labels")
        .arg(std::str::from_utf8(&info.stdout).unwrap())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        labels.status.success(),
        "{}",
        String::from_utf8_lossy(&labels.stderr)
    );
    let range = thala_daemon::release::daemon_schema_range();
    assert_eq!(
        String::from_utf8(labels.stdout).unwrap(),
        format!(
            "thala.daemon-protocol={}\nthala.monitor-wire={}\nthala.schema-range={}..={}\n",
            thala_daemon::release::DAEMON_PROTOCOL,
            thala_daemon::release::MONITOR_WIRE,
            range.writable_min,
            range.writable_max
        )
    );
}

#[test]
fn f_vol3_build_uses_clean_source_tree_in_both_stages() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new("python3")
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", "/usr/bin:/bin")
        .arg("-IB")
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docker/tests/wp4a2-regressions.py"),
        )
        .arg("DriverTests.test_f_vol3_build_entry_injects_tree_only_for_clean_worktree")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("Ran 1 test"), "{stderr}");
}
