//! daemon 主迴圈的 M4 排程入口（規格 §13.5）。WP0b：骨架，只串接各 tick 的掛點；實作屬 WP5。
//! m4-g4-r2-rulings (e)：把 daemon 的設定（含路徑）與 DB 連線傳給 disk、retention、storage_fault 的 tick。

use std::io;

use rusqlite::Connection;

use crate::config::DaemonConfig;

/// 每輪主迴圈呼叫一次（sleep 之前）。內部依序呼叫各子系統的 tick。
pub fn tick(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    crate::github::tick()?;
    crate::disk::tick(connection, config)?;
    crate::retention::tick(connection, config)?;
    crate::storage_fault::probe_tick(connection, config)?;
    crate::container::probe_tick(connection)?;
    crate::uid_lease::tick(connection)?;
    Ok(())
}
