use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// 同一測試行程的兩個 CLI 案例共用候選執行檔。只跑 --lib 時 Cargo 不會預建它，
/// 路徑以本次建置回報為準，避免自訂 target-dir 時讀到別次建置的舊檔。
#[cfg(feature = "test-support")]
pub(super) fn installer_binary() -> &'static Path {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "--offline",
                "--profile",
                "test",
                "-p",
                "thala-daemon",
                "--features",
                "test-support",
                "--bin",
                "thala-installer",
                "--message-format=json-render-diagnostics",
            ])
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|line| {
                let message: serde_json::Value = serde_json::from_str(line).unwrap();
                if message["reason"] == "compiler-artifact"
                    && message["target"]["name"] == "thala-installer"
                {
                    return message["executable"].as_str().map(PathBuf::from);
                }
                None
            })
            .expect("Cargo 未回報 thala-installer 的路徑")
    })
}

pub(super) fn write_executable_without_write_fd(path: &Path, content: &str) {
    let status = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
            "write-executable",
        ])
        .arg(path)
        .arg(content)
        .env_clear()
        .status()
        .expect("spawn executable writer");
    assert!(status.success(), "write executable: {status}");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .expect("chmod executable");
}

pub(super) fn rewrite_executable_without_write_fd(path: &Path, content: &str) {
    std::fs::remove_file(path).expect("remove executable");
    write_executable_without_write_fd(path, content);
}

#[test]
fn write_then_exec_survives_concurrent_forks() {
    let temp = tempfile::tempdir().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let forkers: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::process::Command::new("/bin/true").status();
                }
            })
        })
        .collect();
    for i in 0..300 {
        let script = temp.path().join(format!("stub{i}"));
        write_executable_without_write_fd(&script, "#!/bin/sh\nexit 0\n");
        assert!(std::process::Command::new(&script)
            .status()
            .unwrap()
            .success());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for thread in forkers {
        thread.join().unwrap();
    }
}

#[test]
fn rewrite_executes_new_content() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("stub");
    write_executable_without_write_fd(&script, "#!/bin/sh\nprintf old\n");
    rewrite_executable_without_write_fd(&script, "#!/bin/sh\nprintf new\n");
    let output = std::process::Command::new(&script).output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"new");
}
