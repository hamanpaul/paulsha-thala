//! 線上登記只支援 Linux 同 UID 直接部署。
use super::{CliError, DaemonConfig};
use std::path::{Path, PathBuf};

#[derive(Debug, clap::Subcommand)]
pub(super) enum RepoCommand {
    /// 檢查並種入一個 repo，保留其他 repo 的執行中 job。
    Add {
        #[arg(long, value_name = "ID")]
        repo: String,
        #[arg(long, value_name = "BRANCH", help = "限定目標分支，省略時依 claim")]
        target_branch: Option<String>,
        #[arg(long, value_name = "FILE", help = "此 repo 的 forge 設定 JSON 檔案")]
        forge_config: Option<PathBuf>,
        #[arg(value_name = "SOURCE", help = "本機 repo、bundle 或 URL")]
        source: String,
    },
    /// 取消沒有未結案 claim、未完成 git 操作或存留 worktree 的 repo 登記，保留 checkout 與歷史。
    Remove {
        #[arg(long, value_name = "ID")]
        repo: String,
    },
    /// 列出已登記的 repo、目標分支、載入狀態與可否派工。
    List,
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(super) use linux::{config_lock, offline_message, run};

#[cfg(not(target_os = "linux"))]
pub(super) fn offline_message(_: &DaemonConfig) -> Option<&'static str> {
    None
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(_: &DaemonConfig, _: &Path, _: RepoCommand) -> Result<String, CliError> {
    Err(CliError::Rejected("線上登記只支援 Linux 同 UID 直接部署"))
}
