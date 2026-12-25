//! jev-complexity.py 金鑰來源離線測試（M6 D1-11）：實際測試在 scripts/tests/jev_complexity_key.py。

#[test]
#[cfg(unix)]
fn jev_complexity_key_only_from_explicit_env() {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/tests/jev_complexity_key.py");
    let output = std::process::Command::new("python3")
        .arg("-I")
        .arg(script)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
