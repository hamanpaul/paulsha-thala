//! 儲存故障閂（規格 §11.2）。WP0b：骨架，`probe_tick` 為 no-op；實作屬 WP13。

use std::io;

/// 主迴圈經 `schedule::tick` 呼叫。WP0b：no-op。
pub fn probe_tick() -> io::Result<()> {
    Ok(())
}
