//! WP14c host regressions run by the ordinary unit and integration gates.
//! Synthetic temporary inputs only; no Docker, AI, or credentials are used.
#![cfg(target_os = "linux")]

use std::process::Command;

#[test]
fn wp14c_host_regressions_pass() {
    let output = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docker/tests/wp14c_regressions.py"
        ))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}
