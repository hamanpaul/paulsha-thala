//! 驗證 ship gate 對 feature 條件測試的實際執行行為。

use std::fs;
use std::process::Command;

#[test]
fn ship_gate_executes_feature_gated_failure() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gate: serde_json::Value =
        serde_json::from_slice(&fs::read(repo.join(".thala/gates/integration.json")).unwrap())
            .unwrap();
    assert_eq!(gate["ship_required"], true);
    let hygiene: serde_json::Value =
        serde_json::from_slice(&fs::read(repo.join(".thala/gates/hygiene.json")).unwrap()).unwrap();
    assert_eq!(hygiene["ship_required"], true);
    let fixture = tempfile::tempdir().unwrap();
    fs::create_dir(fixture.path().join("src")).unwrap();
    fs::write(fixture.path().join("Cargo.toml"), "[package]\nname = \"thala-daemon\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\ntest-support = []\n").unwrap();
    fs::write(
        fixture.path().join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"thala-daemon\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(fixture.path().join("src/lib.rs"), "#[cfg(all(test, feature = \"test-support\"))]\n#[test]\nfn synthetic_failure() { panic!(\"synthetic test-support failure\"); }\n").unwrap();
    let command = gate["how_to_execute"].as_str().unwrap();
    thala_daemon::gate_runner::split_cargo_test_args(command).unwrap();
    thala_daemon::gate_runner::validate_cargo_test_definition(
        command,
        gate["required_environment"].as_str().unwrap(),
    )
    .unwrap();
    let mut words = command.split_whitespace();
    assert_eq!(words.next(), Some("cargo"));
    let output = Command::new(env!("CARGO"))
        .args(words)
        .current_dir(fixture.path())
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", fixture.path().join("target"))
        .env("HOME", fixture.path())
        .env("CARGO_HOME", fixture.path().join("cargo-home"))
        .output()
        .unwrap();
    assert!(!output.status.success(), "gate 略過合成失敗測試");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("synthetic_failure ... FAILED"),
        "合成測試未執行：{stdout}"
    );
}
