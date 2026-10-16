//! daemon 主迴圈的 M4 排程入口（規格 §13.5）。WP0b：骨架，只串接各 tick 的掛點；實作屬 WP5。

use std::io;

use rusqlite::Connection;

use crate::config::DaemonConfig;

/// 每輪主迴圈呼叫一次（sleep 之前）。內部依序呼叫各子系統的 tick；WP0b 皆為 no-op。
pub fn tick(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    crate::github::tick(connection, config)?;
    crate::disk::tick()?;
    crate::retention::tick()?;
    crate::storage_fault::probe_tick()?;
    crate::container::probe_tick(connection)?;
    crate::uid_lease::tick(connection)?;
    Ok(())
}
