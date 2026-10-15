//! dispatch gate 與外部效果閘門（規格 §5.7、§4.6）。
//!
//! WP0b 只凍結介面：所有查詢恆回「開放」、開關為 no-op。實作（store 入口、業務寫入同交易檢查、
//! drain／intake）屬 WP3。

use std::io;

use rusqlite::Connection;

/// 啟動序列第 9 步（§5.2）：載入持久化的 gate 狀態。WP0b：no-op。
pub fn load(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}

/// Core 建立 Ready 列前的派工閘門（§5.7）。WP0b：恆開放。
pub fn dispatch_open(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}

/// `git.execute` 前的外部效果閘門（D-27）。WP0b：恆開放。
pub fn git_effects_open(connection: &Connection) -> io::Result<()> {
    let _ = connection;
    Ok(())
}

/// 開關指定 gate（名稱為規格 §4.6 的 gate 名）。WP0b：no-op。
pub fn set_gate(connection: &Connection, gate: &str, open: bool) -> io::Result<()> {
    let _ = (connection, gate, open);
    Ok(())
}
