use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

pub fn write_script(path: &Path, body: &str) {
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
