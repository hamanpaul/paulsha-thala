use std::os::unix::fs::PermissionsExt;
use std::path::Path;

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
