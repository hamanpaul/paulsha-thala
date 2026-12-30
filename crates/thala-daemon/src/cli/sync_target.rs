//! 直接部署只同步一個受管 repo。同步不持有 SQLite 寫入交易，也不開關全域派工閘門。

use super::{CliError, DaemonConfig};

#[derive(Debug, clap::Args)]
pub(super) struct SyncTargetArgs {
    #[arg(long, value_name = "ID", help = "清單模式須指定已登記的 repo")]
    repo: Option<String>,
    #[arg(
        long,
        value_name = "BRANCH",
        help = "分支短名，預設為登記的目標分支或 HEAD 所在分支"
    )]
    branch: Option<String>,
    #[arg(
        long,
        default_value_t = 600,
        value_name = "SECS",
        help = "等候該 repo 鎖定與排空的秒數，0 表示只試一次，服務運作中很容易撞上短暫的共享鎖"
    )]
    timeout: u64,
    #[arg(
        value_name = "SOURCE",
        help = "含同名分支的 bundle、本機路徑、URL 或既有 remote，省略時使用 origin"
    )]
    source: Option<String>,
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(
    _: &DaemonConfig,
    _: &std::path::Path,
    _: &SyncTargetArgs,
) -> Result<String, CliError> {
    Err(CliError::Rejected("同步只支援 Linux 同 UID 直接部署"))
}

#[cfg(target_os = "linux")]
pub(super) use linux::{lock_directory, run};

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::cli::io_at;
    use crate::cli_m4::drain::{active_job_ids, pending_git_operation_ids};
    use crate::gates::SYNC_PENDING;
    use std::fs::{self, File, TryLockError};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::time::{Duration, Instant};
    use thala_domain::ids::CommitId;
    use thala_git::cli::GitCli;
    use thala_store::connection::Connection;

    pub(crate) fn run(
        config: &DaemonConfig,
        path: &Path,
        args: &SyncTargetArgs,
    ) -> Result<String, CliError> {
        if !crate::gates::supports_sync(config) {
            return Err(CliError::Rejected("同步只支援 Linux 同 UID 直接部署"));
        }
        let (id, target) = if config.repos.is_empty() {
            if args
                .repo
                .as_ref()
                .is_some_and(|id| id.is_empty() || *id != config.repo_id)
            {
                return Err(CliError::Rejected("未登記的 repo"));
            }
            (config.repo_id.as_str(), None)
        } else {
            let entry = config
                .repos
                .iter()
                .find(|entry| Some(&entry.repo_id) == args.repo.as_ref())
                .ok_or(CliError::Rejected("清單模式請用 --repo 指定已登記的 repo"))?;
            (entry.repo_id.as_str(), entry.target_branch.as_deref())
        };
        let scoped = config.for_repo(id).map_err(io_at("核對 repo 目錄"))?;
        let dir = Path::new(&scoped.repo_dir).join(".git");
        if config.repos.is_empty() {
            DaemonConfig::check_git_dir(&dir, false).map_err(io_at("核對單 repo 目錄"))?;
        }
        let start = Instant::now();
        let timeout = Duration::from_secs(args.timeout);
        let lock = lock_directory(
            &dir,
            false,
            timeout,
            "等待 repo 鎖逾時，此 repo 正在使用，請稍後重試",
        )?;
        let current = crate::config::load_runtime_config(path)
            .map_err(crate::cli::config_at("重讀 repo 登記"))?;
        if !current.registrations().any(|r| {
            r.repo_id == id && r.repo_dir == scoped.repo_dir && r.target_branch.as_deref() == target
        }) {
            return Err(CliError::Rejected("同步前 repo 登記已變更，請重試"));
        }
        let owner = crate::platform::unix::current_uid_gid();
        let metadata = lock.metadata().map_err(io_at("核對 repo 擁有者"))?;
        if (metadata.uid(), metadata.gid()) != owner {
            return Err(CliError::Rejected("請以受管 repo 的擁有者執行同步"));
        }
        let db = crate::cli::read_only_store(config)?;
        // 舊設定可沒有 repo_id，其所有 claim 共用此 checkout。
        let filter = (!config.repos.is_empty()).then_some(id);
        drain(&db, filter, timeout.saturating_sub(start.elapsed()))?;
        // 在建立同步標記或呼叫 Git 之前只讀取權限。上次中斷留下的標記也要保留。
        let mut violations = crate::layout::sync_object_violations(&dir, owner)
            .map_err(io_at("同步前核對物件庫權限"))?;
        if !violations.is_empty() {
            let total = violations.len();
            violations.truncate(20);
            let limit = if violations.len() < total {
                format!("，只列前 {} 項", violations.len())
            } else {
                String::new()
            };
            return Err(CliError::ConfigRejected(format!(
                "同步前物件庫檢查未通過，共 {total} 項{limit}。尚未抓取物件或變更分支，請先核對並修正。\n{}",
                violations.join("\n")
            )));
        }
        let git = GitCli::open(&scoped.repo_dir).map_err(io_at("開啟 repo"))?;
        let branch = git
            .sync_target_branch(args.branch.as_deref().or(target))
            .map_err(|error| CliError::ConfigRejected(error.to_string()))?;
        if !config.accepts_target(id, &branch) || branch.starts_with("thala/") {
            return Err(CliError::Rejected(
                "不可同步未登記的目標分支或 job 的工作分支",
            ));
        }
        let reference = format!("refs/heads/{branch}");
        // 多層分支的 ref 和 reflog 也不能透過連結寫到其他 checkout。
        for path in [dir.join(&reference), dir.join("logs").join(&reference)] {
            crate::config::check_directory_chain(path.parent().unwrap(), true)
                .map_err(io_at("核對目標分支路徑"))?;
            match fs::symlink_metadata(&path) {
                Ok(info) if info.is_file() => {}
                Ok(_) => return Err(CliError::Rejected("目標分支路徑不是一般檔案")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_at("核對目標分支路徑")(error)),
            }
        }
        let old = git
            .resolve_ref(&reference)
            .map_err(io_at("讀取目前分支"))?
            .ok_or(CliError::Rejected("受管 repo 缺少指定的目標分支"))?;

        // 空目錄是可重入的驗證標記，不保存來源、憑證或另一份 tip。
        // 建立後即使 CLI 中斷，下一次也會依實際 ref 重新核對整個物件庫。
        let pending = dir.join(SYNC_PENDING);
        match fs::create_dir(&pending) {
            Ok(()) => lock.sync_all().map_err(io_at("保存同步標記"))?,
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(&pending).is_ok_and(|m| m.is_dir()) => {}
            Err(e) => return Err(io_at("建立同步標記")(e)),
        }
        let result = advance(
            &db,
            filter,
            &git,
            &branch,
            &reference,
            &old,
            args.source.as_deref(),
        );
        // 即使 fetch 被中止或拒絕快轉也可能已寫入物件。不得略過修正，亦不可倒退分支。
        git.fsck_target()
            .map_err(io_at("fsck 未通過，該 repo 暫停派工與合併，請重跑同步"))?;
        crate::layout::ensure_shared_objects(&dir, owner)
            .map_err(io_at("物件權限未通過，該 repo 暫停派工與合併，請重跑同步"))?;
        fs::remove_dir(&pending)
            .and_then(|_| lock.sync_all())
            .map_err(io_at("解除同步標記"))?;
        let new = result?;
        Ok(format!("repo={id} branch={branch} old={old} new={new}"))
    }

    #[allow(clippy::incompatible_msrv)]
    pub(crate) fn lock_directory(
        dir: &Path,
        shared: bool,
        timeout: Duration,
        waiting: &'static str,
    ) -> Result<File, CliError> {
        let lock = File::open(dir).map_err(io_at("開啟鎖定目錄"))?;
        let start = Instant::now();
        loop {
            match if shared {
                lock.try_lock_shared()
            } else {
                lock.try_lock()
            } {
                Ok(()) => return Ok(lock),
                Err(TryLockError::WouldBlock) if start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(TryLockError::WouldBlock) => return Err(CliError::Rejected(waiting)),
                Err(TryLockError::Error(error)) => return Err(io_at("鎖定目錄")(error)),
            }
        }
    }

    fn drain(db: &Connection, repo: Option<&str>, timeout: Duration) -> Result<(), CliError> {
        let start = Instant::now();
        // 已啟動的 job 仍能由 Core 收取。待處理的 git 操作與佇列需要 Core 推進，不能持鎖等它們。
        loop {
            check_idle(db, repo)?;
            let active_jobs = active_job_ids(db, repo)?;
            if active_jobs.is_empty() {
                return Ok(());
            }
            if start.elapsed() >= timeout {
                return Err(CliError::DrainTimeout {
                    active_jobs,
                    pending_git_operations: vec![],
                });
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn check_idle(db: &Connection, repo: Option<&str>) -> Result<(), CliError> {
        if !crate::gates::git_effects_open(db).map_err(|_| CliError::Store)? {
            return Err(CliError::Rejected("維護中，不能同步"));
        }
        let pending = pending_git_operation_ids(db, repo)?;
        if !pending.is_empty() {
            return Err(CliError::ConfigRejected(format!(
                "尚有未完成的 git 操作：{}",
                pending.join(",")
            )));
        }
        let queued: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM merge_queue WHERE ?1 IS NULL OR repo = ?1)",
                [repo],
                |row| row.get(0),
            )
            .map_err(|_| CliError::Store)?;
        if queued {
            return Err(CliError::Rejected(
                "此 repo 的 merge queue 尚未清空，請待合併完成再同步",
            ));
        }
        Ok(())
    }

    fn advance(
        db: &Connection,
        repo: Option<&str>,
        git: &GitCli,
        branch: &str,
        reference: &str,
        old: &CommitId,
        source: Option<&str>,
    ) -> Result<CommitId, CliError> {
        let new = git
            .fetch_target(branch, source)
            .map_err(io_at("取得上游分支"))?;
        if !git
            .commit_is_ancestor_checked(old, &new, Duration::from_secs(60))
            .map_err(io_at("確認快轉關係"))?
        {
            let (local, upstream) = git
                .target_difference(old, &new)
                .map_err(io_at("統計分支差異"))?;
            return Err(CliError::ConfigRejected(format!(
                "無法快轉 {branch}，目前獨有 {local} 筆提交（{old}），上游獨有 {upstream} 筆提交（{new}），請先在來源整合本地提交"
            )));
        }
        check_idle(db, repo)?;
        if !git
            .update_ref_cas(reference, &new, Some(old))
            .map_err(io_at("CAS 推進目標分支"))?
        {
            return Err(CliError::Rejected(
                "同步期間目標分支已變動，未覆寫，請重新確認",
            ));
        }
        Ok(new)
    }
}
