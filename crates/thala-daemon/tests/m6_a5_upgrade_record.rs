#![cfg(unix)]
#[allow(dead_code)]
#[path = "support/direct_ctl.rs"]
mod direct_ctl;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

fn call(f: &direct_ctl::Fixture, args: &[&str]) -> Output {
    call_with_umask(f, args, "0022")
}

fn call_with_umask(f: &direct_ctl::Fixture, args: &[&str], mask: &str) -> Output {
    Command::new("bash")
        .arg("-c")
        .arg("umask \"$1\"; shift; source \"$1\"; shift; thala_ctl_runtime_upgrade_record \"$@\"")
        .arg("test")
        .arg(mask)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl.d/direct.sh"
        ))
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("THALA_DIRECT_CONFIG", f.tmp.path().join("daemon.json"))
        .output()
        .unwrap()
}

#[test]
fn restrictive_umask_still_writes_readable_record() {
    let f = direct_ctl::Fixture::new();
    let result = call_with_umask(
        &f,
        &[
            "write", "old", "new", "image", "id", "backup", "release", "true", "42", "false", "1",
        ],
        "0777",
    );
    assert!(result.status.success());
    let path = f.tmp.path().join("runtime-upgrade.json");
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let result = call_with_umask(&f, &["get", "runtime"], "0777");
    assert!(result.status.success());
    assert_eq!(result.stdout, b"new\n");
}

#[test]
fn record_roundtrip_and_invalid_data() {
    let f = direct_ctl::Fixture::new();
    let values = [
        "old",
        "new",
        "image",
        "sha256:123",
        "backup",
        "release",
        "true",
        "42",
        "false",
        "123456",
    ];
    let mut args = vec!["write"];
    args.extend(values);
    assert!(call(&f, &args).status.success());
    let path = f.tmp.path().join("runtime-upgrade.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    for (key, value) in [
        "previous_runtime",
        "runtime",
        "image",
        "image_id",
        "backup",
        "previous_release",
        "drain_owned",
        "drain_opened_seq",
        "force",
        "created_unix",
    ]
    .iter()
    .zip(values)
    {
        let out = call(&f, &["get", key]);
        assert!(out.status.success(), "{key}");
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), value);
    }
    assert!(!call(&f, &["get", "unknown"]).status.success());
    assert!(call(&f, &["consume"]).status.success());
    assert!(!call(&f, &["get", "runtime"]).status.success());
    assert!(!call(&f, &["consume"]).status.success());
    assert!(fs::read_dir(f.tmp.path()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("runtime-upgrade.rolled-back-")));
    fs::write(&path, "{").unwrap();
    assert!(!call(&f, &["get", "runtime"]).status.success());
    fs::write(&path, "{}").unwrap();
    assert!(!call(&f, &["get", "runtime"]).status.success());
}

#[test]
fn failed_write_preserves_old_record_and_cleans_temp() {
    let f = direct_ctl::Fixture::new();
    let path = f.tmp.path().join("runtime-upgrade.json");
    fs::write(&path, "old").unwrap();
    // 無效型別在建立暫存檔前失敗；舊紀錄不可被覆蓋。
    assert!(!call(
        &f,
        &[
            "write", "old", "new", "image", "id", "backup", "release", "true", "invalid", "false",
            "1"
        ]
    )
    .status
    .success());
    fs::set_permissions(f.tmp.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let result = call(
        &f,
        &[
            "write", "old", "new", "image", "id", "backup", "release", "true", "42", "false", "1",
        ],
    );
    fs::set_permissions(f.tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    if unsafe_free_non_root() {
        assert!(!result.status.success());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
    }
    // 有效型別但目錄無寫入權限時也不可留下暫存檔。
    if !unsafe_free_non_root() {
        fs::write(&path, "old").unwrap();
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "old");
    assert!(!fs::read_dir(f.tmp.path()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".runtime-upgrade.")));
}

fn unsafe_free_non_root() -> bool {
    Command::new("id").arg("-u").output().unwrap().stdout != b"0\n"
}
