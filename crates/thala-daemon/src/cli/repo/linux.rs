use super::*;
use crate::cli::{config_at, io_at, sync_target::lock_directory};
use crate::config::{load_runtime_config, RepoRegistrationRecord};
use crate::envelope_io::{read_json, read_runtime_document, rename_json_temporary};
use crate::repo_reload::{RepoConfigRecord, RepoReportRecord, CORE_REPOS, DAEMON_REPOS};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;
use thala_git::cli::GitCli;
use thala_store::connection::StoreConnectionReceipt;

mod add;
mod remove;
const WAIT: Duration = Duration::from_secs(5);
const RESTART: &str = "全域設定尚未生效，請先重啟服務再修改 repo 登記";

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// 固定順序為 .git → 設定目錄 → SQLite。鎖住目錄才能跨過原子換檔。
pub(crate) fn config_lock(path: &Path, shared: bool) -> Result<File, CliError> {
    lock_directory(parent(path), shared, WAIT, "等待設定目錄鎖逾時，請稍後重試")
}

fn database(config: &DaemonConfig) -> Result<StoreConnectionReceipt, CliError> {
    crate::cli::read_only_store(config)
}

#[allow(clippy::incompatible_msrv)]
fn read_applied(
    config: &DaemonConfig,
    name: &str,
    lock: &str,
) -> Result<RepoConfigRecord, CliError> {
    let dir = Path::new(&config.paths.state_dir);
    const OFFLINE: &str = "請先確認 daemon 與 Core 正在執行，若已變更全域設定請先重啟服務";
    // 沒有回報時不碰單例鎖，避免恰好擋住服務啟動。重啟後不能採信上一個程序的回報。
    let applied = read_json::<RepoReportRecord>(dir.join(name)).map_err(|error| {
        CliError::Rejected(if error.kind() == std::io::ErrorKind::NotFound {
            OFFLINE
        } else {
            "尚未取得 daemon 與 Core 的 repo 登記，請確認服務版本與啟動狀態"
        })
    })?;
    if crate::platform::process_start_time(applied.pid).ok() != Some(applied.process_start_time) {
        return Err(CliError::Rejected(OFFLINE));
    }
    let file = File::open(dir.join(lock)).map_err(|_| CliError::Rejected(OFFLINE))?;
    if !matches!(
        file.try_lock_shared(),
        Err(std::fs::TryLockError::WouldBlock)
    ) {
        return Err(CliError::Rejected(OFFLINE));
    }
    Ok(applied.repo_config)
}

fn daemon_report(config: &DaemonConfig) -> Result<RepoConfigRecord, CliError> {
    read_applied(config, DAEMON_REPOS, "daemon.lock")
}

fn applied(config: &DaemonConfig) -> Result<[RepoConfigRecord; 2], CliError> {
    Ok([
        daemon_report(config)?,
        read_applied(config, CORE_REPOS, "core.lock")?,
    ])
}

pub(crate) fn offline_message(config: &DaemonConfig) -> Option<&'static str> {
    // 受管直接部署一定要有本次啟動的回報。未受管 Local 也允許只用 CLI 查閱既有資料庫。
    if !crate::gates::supports_sync(config) {
        return None;
    }
    let report = Path::new(&config.paths.state_dir).join(DAEMON_REPOS);
    if !config.managed_release && matches!(report.try_exists(), Ok(false)) {
        return None;
    }
    Some(if daemon_report(config).is_ok() {
        "daemon 正在執行，但 monitor 無法回應，目前為離線讀取。"
    } else {
        "無法確認 daemon 正在執行，目前為離線讀取。"
    })
}

fn check_active(config: &DaemonConfig, path: &Path) -> Result<(), CliError> {
    let metadata = fs::symlink_metadata(path).map_err(io_at("檢查設定檔"))?;
    if !metadata.is_file()
        || metadata.uid() != crate::platform::unix::current_uid_gid().0
        || metadata.mode() & 0o077 != 0
    {
        return Err(CliError::Rejected(
            "daemon.json 須為目前使用者的私有一般檔案，權限 0600",
        ));
    }
    let selected = RepoConfigRecord::new(path, config).map_err(io_at("核對設定"))?;
    for runtime in applied(config)? {
        if runtime.global != selected.global {
            return Err(CliError::Rejected(RESTART));
        }
        if runtime.repos != selected.repos {
            return Err(CliError::Rejected("repo 登記尚未載入，請稍後重試"));
        }
    }
    Ok(())
}

pub(crate) fn run(
    config: &DaemonConfig,
    path: &Path,
    args: RepoCommand,
) -> Result<String, CliError> {
    if !crate::gates::supports_sync(config) {
        return Err(CliError::Rejected("線上登記只支援 Linux 同 UID 直接部署"));
    }
    match args {
        RepoCommand::List => list(config, path),
        RepoCommand::Remove { repo } => {
            check_active(config, path)?;
            remove::run(config, path, &repo)
        }
        RepoCommand::Add {
            repo,
            target_branch,
            forge_config,
            source,
        } => {
            check_active(config, path)?;
            add::run(config, path, repo, target_branch, forge_config, &source)
        }
    }
}

fn checkout(repo: &RepoRegistrationRecord) -> Result<GitCli, CliError> {
    let git = GitCli::open(&repo.repo_dir).map_err(io_at("開啟 checkout"))?;
    if let Some(target) = &repo.target_branch {
        let branch = git
            .sync_target_branch(Some(target))
            .map_err(|e| CliError::ConfigRejected(e.to_string()))?;
        if branch.starts_with("thala/")
            || git
                .branch_tip(&branch.into())
                .map_err(io_at("讀取目標分支"))?
                .as_ref()
                .is_empty()
        {
            return Err(CliError::Rejected("checkout 缺少有效的目標分支"));
        }
    }
    if git
        .head_commit(Path::new(&repo.repo_dir))
        .map_err(io_at("檢查 HEAD"))?
        .is_none()
    {
        return Err(CliError::Rejected("checkout 缺少 HEAD"));
    }
    Ok(git)
}

fn list(config: &DaemonConfig, path: &Path) -> Result<String, CliError> {
    use thala_domain::projection::PauseKey;
    use thala_store::write::pauses;
    let db = database(config)?;
    let running = applied(config);
    let current = RepoConfigRecord::new(path, config).map_err(io_at("讀取設定"))?;
    let tx = db.unchecked_transaction().map_err(|_| CliError::Store)?;
    let allowed = thala_store::facts::launch_permitted(&tx, crate::cli::unix_now())
        .map_err(|_| CliError::Store)?;
    let registrations = config
        .registrations()
        .map(|repo| {
            let scope = PauseKey::Repo(repo.repo_id.as_str().into());
            let records = pauses::active(&tx, Some(&scope)).map_err(|_| CliError::Store)?;
            Ok((repo, records))
        })
        .collect::<Result<Vec<_>, CliError>>()?;
    drop(tx);
    drop(db);
    let mut rows = vec![];
    for (repo, records) in registrations {
        let id = &repo.repo_id;
        let dir = Path::new(&repo.repo_dir);
        let paused = records
            .iter()
            .find(|p| matches!(p.scope, PauseKey::Repo(_)) && p.applied_seq.is_some());
        let state = (|| -> Result<(), String> {
            if let Some(record) = paused {
                return Err(crate::cli::pause::state(record).into());
            }
            let records = running
                .as_ref()
                .map_err(|error| error.message().to_owned())?;
            if records.iter().any(|r| r.global != current.global) {
                return Err(RESTART.into());
            }
            if records
                .iter()
                .any(|r| r.repos.get(id) != current.repos.get(id))
            {
                return Err("待載入".into());
            }
            config
                .for_repo(id)
                .map_err(|error| format!("checkout 無法使用，{error}"))?;
            let _lock =
                crate::gates::RepoAccess::try_acquire(dir, true).ok_or("同步中或等待同步驗證")?;
            checkout(&repo).map_err(|error| match error {
                CliError::IoAt { stage, detail } => format!("{stage}失敗，{detail}"),
                error => error.message().to_owned(),
            })?;
            if !allowed {
                return Err("派工閘門已關閉".into());
            }
            Ok(())
        })();
        let branch = repo.target_branch.as_deref().unwrap_or("依 claim");
        let (yes, state) = match &state {
            Ok(()) => ("是", "已載入"),
            Err(reason) => ("否", reason.as_str()),
        };
        let mut line = format!("repo={id} target_branch={branch} 可派工={yes} 狀態={state}");
        let count = records
            .iter()
            .filter(|p| matches!(p.scope, PauseKey::Claim(_)) && p.applied_seq.is_some())
            .count();
        if count > 0 {
            line.push_str(&format!(" 單獨暫停的 claim={count}"));
        }
        for p in &records {
            let detail = match p.scope {
                PauseKey::Repo(_) => crate::cli::pause::metadata(p),
                PauseKey::Claim(_) => crate::cli::pause::detail(p),
            };
            line.push_str(&format!("  {detail}"));
        }
        rows.push(line);
    }
    // 其餘 repo 已可派工，不代表 daemon 與 Core 都已放下舊登記。
    if let Ok(records) = running {
        for id in records
            .iter()
            .flat_map(|r| r.repos.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            if !id.is_empty() && !current.repos.contains_key(id) {
                rows.push(format!("取消登記待載入 {id}"));
            }
        }
    }
    Ok(rows.join("\n"))
}

fn private_json(
    path: &Path,
    value: &impl serde::Serialize,
) -> Result<tempfile::NamedTempFile, CliError> {
    let mut temp =
        tempfile::NamedTempFile::new_in(parent(path)).map_err(io_at("建立私有設定暫存檔"))?;
    serde_json::to_writer_pretty(&mut temp, value).map_err(io_at("寫入設定"))?;
    temp.as_file().sync_all().map_err(io_at("同步設定"))?;
    Ok(temp)
}

/// 只替換登記欄位，其他全域欄位保留原 JSON，比較基準為持鎖前已驗證過的設定。
fn publish(
    path: &Path,
    config: &DaemonConfig,
    repos: &[RepoRegistrationRecord],
) -> Result<(), CliError> {
    let raw = read_runtime_document(path).map_err(io_at("讀取原設定"))?;
    let mut next: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|error| io_at("讀取原設定")(crate::cli::json_diagnostic(&error)))?;
    for key in ["repo_dir", "repo_id", "forge"] {
        next.as_object_mut()
            .ok_or(CliError::Rejected("設定格式錯誤"))?
            .remove(key);
    }
    next["repos"] = serde_json::to_value(repos).map_err(io_at("建立登記"))?;
    let temp = private_json(path, &next)?;
    let validated = load_runtime_config(temp.path()).map_err(config_at("驗證新設定"))?;
    if RepoConfigRecord::new(path, &validated)
        .map_err(io_at("核對設定"))?
        .global
        != RepoConfigRecord::new(path, config)
            .map_err(io_at("核對設定"))?
            .global
    {
        return Err(CliError::Rejected(RESTART));
    }
    if config.repos.is_empty() {
        let mut backup = tempfile::Builder::new()
            .prefix("daemon.json.before-repos-")
            .tempfile_in(parent(path))
            .map_err(io_at("建立單 repo 設定備份"))?;
        backup
            .write_all(&raw)
            .and_then(|_| backup.as_file().sync_all())
            .map_err(io_at("同步單 repo 設定備份"))?;
        let (_, saved) = backup.keep().map_err(io_at("保留單 repo 設定備份"))?;
        File::open(parent(path))
            .and_then(|dir| dir.sync_all())
            .map_err(io_at("同步設定目錄"))?;
        eprintln!("原設定已備份至 {}。僅換檔可還原設定。從第一筆多 repo 寫入（含原 repo 的新 gate）起，退回舊版需要轉換前的完整備份。", saved.display());
    }
    rename_json_temporary(temp.path(), path).map_err(io_at("原子替換設定，請重讀確認結果"))
}

fn recheck(path: &Path, config: &DaemonConfig) -> Result<(), CliError> {
    let latest = load_runtime_config(path).map_err(config_at("重讀設定"))?;
    if &latest != config {
        return Err(CliError::Rejected("設定已由其他操作更新，請重試"));
    }
    check_active(config, path)
}
