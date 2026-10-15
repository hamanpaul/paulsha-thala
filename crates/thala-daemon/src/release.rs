//! daemon 端 M4 release 處理（規格 §9）。WP0b：骨架；實作屬 WP11。

use std::io;

use rusqlite::Connection;

/// 啟動序列第 6 步（§5.2）。WP0b：no-op。
pub fn startup() -> io::Result<()> {
    Ok(())
}

/// 主迴圈：處理 `release_requests`。WP0b：no-op。
pub fn process_requests(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}

/// 目前執行中的 Core release 是否與本 binary 相容（§9.3）。WP0b：恆回相容。
pub fn current_compatible() -> bool {
    true
}
