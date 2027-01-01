//! 升級後的收尾清理（#219）。規則測試在 scripts/tests/cleanup.py，這裡另測 thala-ctl 的參數與路徑。
#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::{executable, Fixture};
use std::fs;
use std::process::Command;

#[test]
fn cleanup_rules() {
    let output = Command::new("python3")
        .arg("-I")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/tests/cleanup.py"
        ))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ctl_passes_deployment_paths() {
    let f = Fixture::new();
    let r = f.tmp.path();
    executable(
        &r.join("fakebin/python3"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in */cleanup.py) printf '%s\\n' \"$@\" > '{}/args'; echo 'OK 測試'; exit 0;; esac\nexec /usr/bin/python3 \"$@\"\n",
            r.display()
        ),
    );
    let code = |args: &[&str]| f.run(&[&["cleanup"], args].concat()).status.code().unwrap();
    assert_eq!(code(&["--apply", "--min-age", "48"]), 0);
    let text = fs::read_to_string(r.join("args")).unwrap();
    let args = text.lines().collect::<Vec<_>>();
    let value = |flag: &str| args[args.iter().position(|arg| *arg == flag).unwrap() + 1];
    assert_eq!(
        value("--runtimes"),
        r.join("runtimes").display().to_string()
    );
    assert_eq!(
        value("--record"),
        r.join("runtime-upgrade.json").display().to_string()
    );
    assert_eq!(value("--min-age"), "48");
    assert!(args.contains(&"--apply"));
    for bad in [&["--min-age"][..], &["--min-age", "x"], &["--all"]] {
        assert_eq!(code(bad), 2);
    }
}
