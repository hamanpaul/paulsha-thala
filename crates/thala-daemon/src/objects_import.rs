//! attempt object 目錄的匯入與 builder 量測的 object context（規格 §8.5、D-2）。WP0b：骨架；實作屬 WP8。

use std::collections::BTreeMap;
use std::io;

use rusqlite::Connection;
use thala_domain::job::{JobRef, LaunchRecord};
use thala_git::cli::GitCli;

use crate::config::RuntimePaths;

/// harvest 在第一個需要新物件的共用 repo 查詢之前匯入 attempt 物件（§13.6 第 27 列）。
///
/// 回傳 `Ok(true)` 表示匯入並通過 fsck（或 Local 部署不需匯入）；`Ok(false)` 表示拒絕（呼叫端走
/// `Failed(BranchMutation)` 路徑並記 doctor `ObjectImportRejected`）；`Err` 為本機 IO 錯誤。
/// WP0b：恆回 `Ok(true)`（Local 行為不變）。
pub fn import_attempt(
    connection: &Connection,
    git: &GitCli,
    paths: &RuntimePaths,
    timeout_secs: u64,
    job: &JobRef,
    launch: &LaunchRecord,
) -> io::Result<bool> {
    let _ = (connection, git, paths, timeout_secs, job, launch);
    Ok(true)
}

/// builder 量測時的 object context（額外環境變數）。Local 部署回空。WP0b：恆回空。
pub fn object_context(launch: &LaunchRecord) -> io::Result<BTreeMap<String, String>> {
    let _ = launch;
    Ok(BTreeMap::new())
}
