use super::*;
use crate::cli_m4::drain::{active_job_ids, pending_git_operation_ids};
use crate::worktree::{claim_for_managed_path, managed_worktree_directories};
use thala_domain::digest::Digest;

// 原單 repo 及手動登記的 checkout 不一定在 git/<repo_id>。只保留目錄，
// 不保存 forge 或其他設定。daemon 和 Core 的登記來源仍只有 daemon.json。
fn location(path: &Path, id: &str) -> PathBuf {
    let key = Digest::of(&(path.file_name().and_then(|n| n.to_str()), id));
    parent(path).join(format!("repo-checkout-{key}.json"))
}

pub(super) fn retained_checkout(path: &Path, id: &str) -> Result<Option<PathBuf>, CliError> {
    let file = location(path, id);
    match fs::symlink_metadata(&file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_at("檢查保留的 checkout 路徑")(error)),
        Ok(meta)
            if meta.is_file()
                && meta.mode() & 0o077 == 0
                && meta.uid() == crate::platform::unix::current_uid_gid().0 =>
        {
            read_json(file)
                .map(Some)
                .map_err(io_at("讀取保留的 checkout 路徑"))
        }
        Ok(_) => Err(CliError::Rejected(
            "保留的 checkout 路徑檔須為目前使用者的私有一般檔案",
        )),
    }
}

fn blockers(db: &rusqlite::Connection, id: &str) -> Result<Vec<String>, CliError> {
    let mut query = db
        .prepare(
            "SELECT '未結案 claim ' || claim_id FROM claims WHERE repo=?1 AND closure_kind IS NULL
         UNION ALL
         SELECT '存留 worktree ' || w.path FROM worktrees w JOIN claims c ON c.claim_id=w.claim_id
          WHERE c.repo=?1 AND w.deleted_seq IS NULL ORDER BY 1",
        )
        .map_err(|_| CliError::Store)?;
    let mut reasons = query
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(|_| CliError::Store)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CliError::Store)?;
    let repo = thala_domain::projection::PauseKey::Repo(id.into());
    if thala_store::write::pauses::active(db, Some(&repo))
        .map_err(|_| CliError::Store)?
        .iter()
        .any(|p| p.scope == repo)
    {
        reasons.push("repo 有暫停紀錄，請先恢復並等候 Core 套用".into());
    }
    for op in pending_git_operation_ids(db, Some(id))? {
        reasons.push(format!("未完成 git 操作 {op}"));
    }
    for job in active_job_ids(db, Some(id))? {
        reasons.push(format!("執行中 job {job}"));
    }
    Ok(reasons)
}

fn check_worktrees(
    config: &DaemonConfig,
    scoped: &DaemonConfig,
    db: &rusqlite::Connection,
) -> Result<(), CliError> {
    let main = Path::new(&scoped.repo_dir)
        .canonicalize()
        .map_err(io_at("確認主 checkout"))?;
    let git = GitCli::open(&main).map_err(io_at("開啟 checkout"))?;
    let kept = |p: &Path| CliError::ConfigRejected(format!("存留 worktree {}", p.display()));
    let mut found = false;
    for record in git.worktree_list().map_err(io_at("列出 Git worktree"))? {
        let path = Path::new(&record.path);
        if path != main {
            return Err(kept(path));
        }
        found = true;
    }
    if !found {
        return Err(CliError::Rejected("Git 清單中找不到主 checkout"));
    }
    // Git 不一定列出損壞或僅剩管理目錄的 worktree。
    let admin = main.join(".git/worktrees");
    match fs::read_dir(&admin) {
        Ok(mut entries) => {
            if let Some(entry) = entries
                .next()
                .transpose()
                .map_err(io_at("讀取 worktree 登記"))?
            {
                return Err(kept(&entry.path()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_at("讀取 worktree 登記")(e)),
    }
    let root = Path::new(&scoped.paths.worktree_root);
    let legacy = Path::new(&config.paths.worktree_root);
    if let Some(path) = managed_worktree_directories(root)
        .map_err(io_at("檢查 worktree 目錄"))?
        .first()
    {
        return Err(kept(path));
    }
    for path in managed_worktree_directories(legacy).map_err(io_at("檢查舊 worktree 目錄"))? {
        let Some(claim) = claim_for_managed_path(legacy, &path) else {
            return Err(kept(&path));
        };
        let other: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id=?1 AND repo<>?2)",
                [claim.as_ref(), scoped.repo_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|_| CliError::Store)?;
        if !other {
            return Err(kept(&path));
        }
    }
    Ok(())
}

pub(super) fn run(config: &DaemonConfig, path: &Path, id: &str) -> Result<String, CliError> {
    let Some(entry) = config.registrations().find(|r| r.repo_id == id) else {
        return if retained_checkout(path, id)?.is_some() {
            Ok(format!("repo={id} 已取消登記，保留 checkout 與歷史"))
        } else {
            Err(CliError::Rejected("repo 未登記"))
        };
    };
    if config.repos.len() <= 1 {
        return Err(CliError::Rejected("不可移除最後一個 repo"));
    }
    let scoped = config.for_repo(id).map_err(io_at("核對 repo 目錄"))?;
    let git_dir = Path::new(&entry.repo_dir).join(".git");
    let _repo = lock_directory(&git_dir, false, WAIT, "等待 repo 鎖逾時，請稍後重試")?;
    if git_dir
        .join(crate::gates::SYNC_PENDING)
        .try_exists()
        .map_err(io_at("檢查同步標記"))?
    {
        return Err(CliError::Rejected(
            "該 repo 有未完成的同步，請先重跑 sync-target",
        ));
    }
    let _writer = config_lock(path, false)?;
    recheck(path, config)?;
    let db = database(config)?;
    let reasons = blockers(&db, id)?;
    if !reasons.is_empty() {
        return Err(CliError::ConfigRejected(format!(
            "repo={id} 無法移除，{}",
            reasons.join("、")
        )));
    }
    check_worktrees(config, &scoped, &db)?;
    drop(db);
    let mut next = config.repos.clone();
    next.retain(|repo| repo.repo_id != id);
    let file = location(path, id);
    let saved = private_json(&file, &entry.repo_dir)?;
    rename_json_temporary(saved.path(), &file).map_err(io_at("保留 checkout 路徑"))?;
    publish(path, config, &next)?;
    Ok(format!(
        "repo={id} 已取消登記，保留 checkout {} 與歷史",
        entry.repo_dir
    ))
}
