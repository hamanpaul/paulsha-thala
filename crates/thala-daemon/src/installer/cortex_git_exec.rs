//! Git 清理操作的唯讀觀察與條件式 ref 更新。
use std::path::Path;
use std::process::Command;

/// 對完整 ref 執行觀察與條件式刪除。
pub trait GitPort {
    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String>;
    fn delete_ref(&self, repo: &Path, name: &str, old_oid: &str) -> Result<(), String>;
}

/// 使用 Git 命令列實作的 adapter。
pub struct CommandGitPort;

fn command(repo: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|e| e.to_string())
}

fn valid_ref(name: &str) -> bool {
    name.starts_with("refs/") && !name.starts_with("refs/-")
}

impl GitPort for CommandGitPort {
    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String> {
        if !valid_ref(name) {
            return Err("ref 名稱錯誤".into());
        }
        let output = command(repo, &["rev-parse", "--verify", "--quiet", name])?;
        if output.status.success() {
            let oid = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
            Ok(Some(oid.trim().to_owned()))
        } else if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err("讀取 ref 失敗".into())
        }
    }

    fn delete_ref(&self, repo: &Path, name: &str, old_oid: &str) -> Result<(), String> {
        if !valid_ref(name)
            || old_oid == "0000000000000000000000000000000000000000"
            || old_oid.len() != 40
            || !old_oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("ref 或 OID 錯誤".into());
        }
        let output = command(repo, &["update-ref", "-d", name, old_oid])?;
        if output.status.success() {
            Ok(())
        } else {
            Err("刪除 ref 失敗".into())
        }
    }
}
