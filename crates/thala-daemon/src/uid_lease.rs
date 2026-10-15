//! UID 租約（規格 §8.1）。WP0b：骨架；實作屬 WP8。

use std::io;

use rusqlite::Connection;
use thala_domain::job::JobRef;

use crate::config::DaemonConfig;

/// launch 準備時把 UID 租約結果落到 job 環境（§13.5）。
///
/// 租約在 launch 的 IMMEDIATE 交易內取得（§13.6 第 31 列，WP3）；此函式只把交易內已取得的
/// 租約結果落到 job 環境（WP8）。WP0b：no-op。
pub fn lease_apply(connection: &Connection, config: &DaemonConfig, job: &JobRef) -> io::Result<()> {
    let _ = (connection, config, job);
    Ok(())
}

/// 收取前確認該 job 的 UID 已無存活程序（§8.1，§13.6 第 29 列）。
/// WP0b：恆回 true（Local 部署不變）。
pub fn processes_cleared(connection: &Connection, job: &JobRef) -> io::Result<bool> {
    let _ = (connection, job);
    Ok(true)
}

/// 啟動序列第 8 步（§5.2）。WP0b：no-op。
pub fn reconcile(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}

/// 主迴圈經 `schedule::tick` 呼叫（分層回收與清理）。WP0b：no-op。
pub fn tick(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}
