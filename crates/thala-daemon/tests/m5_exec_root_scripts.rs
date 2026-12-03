//! F-AUD11 host 邊界；只使用 PATH Docker stub，不連真 Docker。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn m5_aud11_exec_root_m5_items_fixed_argv_no_free_params() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("docker");
    let log = tmp.path().join("docker.argv");
    fs::write(
        &stub,
        "#!/bin/bash\nprintf '%s\\0' \"$@\" >\"$DOCKER_LOG\"\nexit 100\n",
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl.d");
    let run = |args: &[&str]| {
        Command::new("/bin/bash")
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", tmp.path().display()))
            .env("HOME", tmp.path())
            .env("DOCKER_LOG", &log)
            .env("THALA_CONTAINER", "fixture-container")
            .current_dir(tmp.path())
            .args([
                "-c",
                "set -euo pipefail; source \"$1/common.sh\"; source \"$1/exec.sh\"; shift; thala_ctl_exec_root \"$@\"",
                "fixture",
            ])
            .arg(&scripts)
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["m5", "uid-probe", "/etc/shadow"],
        vec!["m5", "uid-probe", "--uid", "0"],
        vec!["m5", "uid-probe", ""],
        vec!["m5", "gc-readback", "--x"],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("不在 exec-root 白名單"));
        assert!(!log.exists(), "拒絕的 argv 不得到達 Docker");
    }
    let output = run(&["m5", "uid-probe"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let argv = fs::read_to_string(&log).unwrap();
    let argv: Vec<_> = argv.trim_end_matches('\0').split('\0').collect();
    assert_eq!(argv.len(), 11, "只能轉送固定的 Docker 與 thala argv");
    assert_eq!(
        &argv[..6],
        &["exec", "--user", "root", "fixture-container", "sh", "-c"]
    );
    assert_eq!(&argv[7..], &["thala-ctl", "thala", "m5", "uid-probe"]);

    fs::remove_file(&log).unwrap();
    let output = run(&["m5", "gc-readback"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let argv = fs::read_to_string(&log).unwrap();
    let argv: Vec<_> = argv.trim_end_matches('\0').split('\0').collect();
    assert_eq!(argv.len(), 11, "只能轉送固定的 Docker 與 thala argv");
    assert_eq!(&argv[7..], &["thala-ctl", "thala", "m5", "gc-readback"]);

    let cli = Command::new(env!("CARGO_BIN_EXE_thala"))
        .env_clear()
        .env("HOME", tmp.path())
        .current_dir(tmp.path())
        .args(["m5", "gc-readback", "--x"])
        .output()
        .unwrap();
    assert_eq!(cli.status.code(), Some(2), "{cli:?}");
    assert!(
        String::from_utf8_lossy(&cli.stderr).contains("參數格式錯誤"),
        "{cli:?}"
    );
}
