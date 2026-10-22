//! Container-driver counterexamples run without Docker; actual acceptance is wp14.sh.
// The WP14 driver (docker/tests/wp14.py) exists only to run the Linux container acceptance
// (docs/m4-spec.md m4-wp14a-merge / §12.4); its regression suite stubs docker, thala-ctl and
// the image's /usr/bin, /bin/sh and passwd with shebang scripts, so it is Linux-only by design.
// It still runs in the Linux CI job; no Windows behavior is covered by it.
#[cfg(target_os = "linux")]
#[test]
fn wp14_container_driver_rejects_false_green_and_upgrade_contract_breaks() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let work = tempfile::tempdir().expect("isolated HOME");
    let python = "python3";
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
