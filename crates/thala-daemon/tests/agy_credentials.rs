use serde_json::Value;

#[test]
fn agy_harness_declares_only_its_login_file() {
    let table: Value = serde_json::from_str(include_str!("../harness/agy.json")).unwrap();
    assert_eq!(
        table["credential_files"],
        serde_json::json!([".gemini/antigravity-cli/antigravity-oauth-token"])
    );
}

#[cfg(unix)]
#[test]
fn sync_agy_uses_only_synthetic_nonempty_file_without_disclosure() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let relative = ".gemini/antigravity-cli/antigravity-oauth-token";
    let source = root.join("source").join(relative);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let secret = "synthetic-login-fixture";
    fs::write(&source, secret).unwrap();
    let ctl =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
    let run = || {
        Command::new("bash")
            .arg(&ctl)
            .args(["sync-creds", "--harness", "agy"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("THALA_HOST_ROOT", root.join("host"))
            .env("THALA_CREDENTIAL_SOURCE", root.join("source"))
            .env("THALA_CONTAINER", "thala-ci-vendor-none")
            .env("THALA_HOST_DISK_PATHS", root)
            .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
            .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
            .output()
            .unwrap()
    };
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
    let dest = root.join("host/creds/gemini/antigravity-cli/antigravity-oauth-token");
    assert_eq!(fs::read(&dest).unwrap(), secret.as_bytes());
    assert_eq!(
        fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let removed = Command::new("bash")
        .arg(&ctl)
        .args(["sync-creds", "--remove", "agy"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("THALA_HOST_ROOT", root.join("host"))
        .env("THALA_HOST_DISK_PATHS", root)
        .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
        .output()
        .unwrap();
    assert!(removed.status.success());
    assert!(!dest.exists());
    fs::write(source, "").unwrap();
    assert!(!run().status.success());
}
