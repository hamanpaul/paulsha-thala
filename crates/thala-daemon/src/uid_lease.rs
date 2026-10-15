//! UID 租約（規格 §8.1）。WP0b：骨架；實作屬 WP8。

use std::io;

use rusqlite::Connection;
use thala_domain::job::JobRef;

/// launch 準備時取得 UID 租約（§13.5；WP0b：no-op）。
pub fn lease(job: &JobRef) -> io::Result<()> {
    let _ = job;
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
