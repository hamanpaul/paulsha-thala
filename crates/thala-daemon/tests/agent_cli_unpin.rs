#[test]
#[cfg(target_os = "linux")]
fn production_version_regressions_run_in_cargo_gate() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new("python3")
        .arg(root.join("docker/tests/test_agent_cli_unpin.py"))
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("Ran 3 tests"), "{stderr}");
}
