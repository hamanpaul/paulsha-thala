//! A3-9b：三個 harness wrapper 從自身位置定位同一產物（設計 §5.2），
//! 不依賴 `/opt/harness`、`/opt/node` 等固定安裝路徑。只使用暫存目錄與合成工具。
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn write_exec(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // 不由測試行程持有寫入描述元：其他執行緒此刻 fork 的子行程會暫時繼承它，
    // 立刻執行時得到 ETXTBSY（#101）。由 /bin/sh 寫出，寫完即關閉。
    let status = Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && printf '%s' \"$2\" > \"$1\"",
            "write-executable",
        ])
        .arg(path)
        .arg(body)
        .env_clear()
        .status()
        .unwrap();
    assert!(status.success(), "write executable: {status}");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// 在 `prefix` 下建出 `<prefix>/harness`、`<prefix>/node` 並放入三個真 wrapper 與標記工具。
fn install(prefix: &Path, marker: &str) {
    let harness = prefix.join("harness");
    for name in ["agy", "copilot", "pi"] {
        let src = repo_root().join(format!("docker/harness/{name}-wrapper.sh"));
        write_exec(
            &harness.join("bin").join(name),
            &fs::read_to_string(src).unwrap(),
        );
    }
    let tool = |what: &str| format!("#!/bin/sh\nprintf '%s\\n' \"{marker}:{what}\"\n");
    write_exec(&harness.join("bin/agy-real"), &tool("agy"));
    write_exec(&harness.join("node_modules/.bin/copilot"), &tool("copilot"));
    write_exec(&prefix.join("node/bin/node"), &tool("node"));
    fs::create_dir_all(harness.join("node_modules/@earendil-works/pi-coding-agent/dist/bundle"))
        .unwrap();
    fs::write(
        harness.join("node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"),
        "",
    )
    .unwrap();
}

fn run(wrapper: &Path, cwd: &Path, home: &Path, args: &[&str]) -> String {
    let out = Command::new(wrapper)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn expect_all(prefix: &Path, home: &Path, cwd: &Path, marker: &str) {
    let bin = prefix.join("harness/bin");
    assert_eq!(
        run(&bin.join("agy"), cwd, home, &["--version"]),
        format!("{marker}:agy")
    );
    assert_eq!(
        run(&bin.join("copilot"), cwd, home, &["--version"]),
        format!("{marker}:copilot")
    );
    assert_eq!(
        run(&bin.join("pi"), cwd, home, &["--version"]),
        format!("{marker}:node")
    );
}

#[test]
fn wrappers_run_from_a_non_default_prefix_without_default_tool_paths() {
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().join("custom-prefix");
    install(&prefix, "mine");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    // 預設工具位置若存在，下面的標記比對仍會證明沒有改用它們；此處只留下事實紀錄。
    expect_all(&prefix, &home, temp.path(), "mine");
}

#[test]
fn wrappers_use_their_own_artifact_when_another_version_sits_elsewhere() {
    let temp = tempfile::tempdir().unwrap();
    let mine = temp.path().join("mine");
    let other = temp.path().join("other");
    install(&mine, "mine");
    install(&other, "other");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    // 另一版本在 PATH、工作目錄皆可見，仍須使用與 wrapper 同次打包的版本。
    let out = Command::new(mine.join("harness/bin/agy"))
        .arg("--version")
        .current_dir(other.join("harness/bin"))
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", other.join("harness/bin").display()),
        )
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "mine:agy");
    expect_all(&mine, &home, &other.join("harness/bin"), "mine");

    // 經 symlink 啟動時，先解析到產物內的實際 wrapper。
    let link = other.join("harness/bin/pi-link");
    symlink(mine.join("harness/bin/pi"), &link).unwrap();
    assert_eq!(run(&link, temp.path(), &home, &["--version"]), "mine:node");
}
