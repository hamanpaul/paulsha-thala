//! Git 清理操作的唯讀觀察與條件式 ref 更新。
use std::path::Path;
use std::process::Command;

/// 對完整 ref 執行觀察與條件式刪除。
pub trait GitPort {
    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String>;
    fn delete_ref(&self, repo: &Path, name: &str, old_oid: &str) -> Result<(), String>;
    fn worktrees(&self, repo: &Path) -> Result<Vec<String>, String>;
    fn heads(&self, repo: &Path) -> Result<Vec<(String, String)>, String>;
    fn status_empty(&self, repo: &Path) -> Result<bool, String>;
    fn stash_count(&self, repo: &Path) -> Result<usize, String>;
    fn clone_unreachable_count(&self, repo: &Path, oid: &str) -> Result<usize, String>;
    fn main_unreachable_count(
        &self,
        repo: &Path,
        oid: &str,
        excluded: &[String],
    ) -> Result<usize, String>;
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

fn valid_oid(oid: &str) -> bool {
    oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_ref(name: &str) -> bool {
    name.starts_with("refs/") && !name.starts_with("refs/-")
}

fn output(repo: &Path, args: &[&str]) -> Result<String, String> {
    let result = command(repo, args)?;
    if !result.status.success() {
        return Err("Git 觀察失敗".into());
    }
    String::from_utf8(result.stdout).map_err(|e| e.to_string())
}

fn count(repo: &Path, args: &[&str]) -> Result<usize, String> {
    output(repo, args)?
        .trim()
        .parse()
        .map_err(|_| "Git 計數錯誤".into())
}

impl GitPort for CommandGitPort {
    fn worktrees(&self, repo: &Path) -> Result<Vec<String>, String> {
        Ok(output(repo, &["worktree", "list", "--porcelain"])?
            .split("\n\n")
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn heads(&self, repo: &Path) -> Result<Vec<(String, String)>, String> {
        output(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads/",
            ],
        )?
        .lines()
        .map(|line| {
            let (name, oid) = line.split_once(' ').ok_or("head 格式錯誤")?;
            Ok((name.to_owned(), oid.to_owned()))
        })
        .collect()
    }

    fn status_empty(&self, repo: &Path) -> Result<bool, String> {
        Ok(output(repo, &["status", "--porcelain"])?.is_empty())
    }

    fn stash_count(&self, repo: &Path) -> Result<usize, String> {
        Ok(output(repo, &["stash", "list", "--format=%H"])?
            .lines()
            .count())
    }

    fn clone_unreachable_count(&self, repo: &Path, oid: &str) -> Result<usize, String> {
        if !valid_oid(oid) {
            return Err("OID 錯誤".into());
        }
        count(repo, &["rev-list", "--count", oid, "--not", "--remotes"])
    }

    fn main_unreachable_count(
        &self,
        repo: &Path,
        oid: &str,
        excluded: &[String],
    ) -> Result<usize, String> {
        if !valid_oid(oid) || excluded.iter().any(|name| !valid_ref(name)) {
            return Err("ref 或 OID 錯誤".into());
        }
        output(repo, &["cat-file", "-e", oid])?;
        let mut args = vec!["rev-list", "--count", oid, "--not"];
        let exclusions: Vec<Vec<String>> = ["refs/heads/", "refs/remotes/", "refs/tags/"]
            .iter()
            .map(|prefix| {
                excluded
                    .iter()
                    .filter_map(|name| name.strip_prefix(prefix).map(|n| format!("--exclude={n}")))
                    .collect()
            })
            .collect();
        for (group, patterns) in ["--branches", "--remotes", "--tags"]
            .iter()
            .zip(&exclusions)
        {
            args.extend(patterns.iter().map(String::as_str));
            args.push(group);
        }
        count(repo, &args)
    }

    fn ref_oid(&self, repo: &Path, name: &str) -> Result<Option<String>, String> {
        if !valid_ref(name) || !command(repo, &["check-ref-format", name])?.status.success() {
            return Err("ref 名稱錯誤".into());
        }
        let refs = output(
            repo,
            &["for-each-ref", "--format=%(refname) %(objectname)", name],
        )?;
        for line in refs.lines() {
            let (found, oid) = line.split_once(' ').ok_or("ref 格式錯誤")?;
            if found == name {
                return Ok(Some(oid.to_owned()));
            }
        }
        Ok(None)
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

/// 各類固定清單項目的缺席驗證結果，依清單順序排列。
pub struct GitVerificationRecord {
    pub refs: Vec<Result<bool, String>>,
    pub worktrees: Vec<Result<bool, String>>,
    pub clones: Vec<Result<bool, String>>,
}

/// 分別驗證 ref、登記 metadata 與 clone 目錄。
pub fn verify_git_absent(
    port: &dyn GitPort,
    record: &super::cortex_git::GitRecord,
) -> GitVerificationRecord {
    use super::cortex_removal_exec::verify_absent_items;
    let refs = record
        .refs
        .iter()
        .map(|r| {
            port.ref_oid(Path::new(&r.common_dir), &r.ref_name)
                .map(|oid| oid.is_none())
        })
        .collect();
    let worktrees = record
        .worktrees
        .iter()
        .map(|w| Path::new(&w.common_dir).join("worktrees").join(&w.metadata))
        .collect::<Vec<_>>();
    let clones = record
        .clones
        .iter()
        .map(|c| Path::new(&c.path).to_path_buf())
        .collect::<Vec<_>>();
    GitVerificationRecord {
        refs,
        worktrees: verify_absent_items(&worktrees),
        clones: verify_absent_items(&clones),
    }
}
