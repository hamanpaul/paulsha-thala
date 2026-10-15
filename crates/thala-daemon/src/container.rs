//! 容器模式的啟動檢查與 docker API 週期探測（規格 §5.2 第 2 步、D-12）。WP0b：骨架；實作屬 WP4a-1。

use std::io;

/// 啟動序列第 2 步（§5.2）。WP0b：no-op。
pub fn preflight() -> io::Result<()> {
    Ok(())
}

/// 主迴圈經 `schedule::tick` 呼叫（docker API 週期探測）。WP0b：no-op。
pub fn probe_tick() -> io::Result<()> {
    Ok(())
}
