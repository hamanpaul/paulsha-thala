//! Container-driver counterexamples run without Docker; actual acceptance is wp14.sh.
#[test]
fn wp14_container_driver_rejects_false_green_and_upgrade_contract_breaks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let work = tempfile::tempdir().expect("isolated HOME");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let output = std::process::Command::new(python)
        .arg(root.join("docker/tests/wp14_regressions.py"))
        .env("HOME", work.path())
        .env("USERPROFILE", work.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("run WP14 driver counterexamples");
    assert!(
        output.status.success(),
        "WP14 counterexamples:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
